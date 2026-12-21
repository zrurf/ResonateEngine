//! Parse `.rschema` XML elements into raw declarations

use crate::diagnostic::DiagnosticBag;
use crate::xml::{Pos, XmlElement};

#[derive(Debug, Clone)]
pub(crate) struct RawModule {
    pub name: String,
    pub version: u32,
    pub file: String,
    pub pos: Pos,
    pub imports: Vec<RawImport>,
    pub enums: Vec<RawEnum>,
    pub bitmasks: Vec<RawBitmask>,
    pub structs: Vec<RawStruct>,
    pub components: Vec<RawComponent>,
    pub nodes: Vec<RawNode>,
}

#[derive(Debug, Clone)]
pub(crate) struct RawImport {
    pub module: String,
    pub version: u32,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawEnum {
    pub name: String,
    pub width: String,
    pub values: Vec<RawEnumValue>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawEnumValue {
    pub name: String,
    pub value: Option<String>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawBitmask {
    pub name: String,
    pub width: String,
    pub values: Vec<RawBitmaskValue>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawBitmaskValue {
    pub name: String,
    pub bit: Option<String>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawStruct {
    pub name: String,
    pub fields: Vec<RawField>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawField {
    pub name: String,
    pub type_text: String,
    pub optional: bool,
    pub min: Option<String>,
    pub max: Option<String>,
    pub default: Option<String>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawComponent {
    pub name: String,
    pub version: u32,
    pub derived: bool,
    pub fields: Vec<RawField>,
    pub migrations: Vec<RawMigration>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawMigration {
    pub from: u32,
    pub to: u32,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawNode {
    pub name: String,
    pub version: u32,
    pub fields: Vec<RawNodeField>,
    pub uses: Vec<RawNodeUse>,
    pub children_allow: Vec<String>,
    pub migrations: Vec<RawMigration>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawNodeUse {
    pub component: String,
    pub expose: Vec<String>,
    pub overrides: Vec<(String, String, Pos)>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct RawNodeField {
    pub name: String,
    pub type_text: String,
    pub pos: Pos,
}

pub(crate) fn is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(crate) fn is_module_id(text: &str) -> bool {
    !text.is_empty() && text.split('.').all(is_ident)
}

fn report(file: &str, pos: Pos, diags: &mut DiagnosticBag, code: &str, message: String) {
    diags.error(file, pos.line, pos.column, code, message);
}

fn check_attrs(file: &str, el: &XmlElement, allowed: &[&str], diags: &mut DiagnosticBag) -> bool {
    let mut ok = true;
    for attr in &el.attrs {
        if !allowed.contains(&attr.name.as_str()) {
            report(
                file,
                attr.pos,
                diags,
                "schema.unknown-attr",
                format!("unknown attribute '{}' on <{}>", attr.name, el.name),
            );
            ok = false;
        }
    }
    ok
}

fn require_attr(
    file: &str,
    el: &XmlElement,
    name: &str,
    diags: &mut DiagnosticBag,
) -> Option<String> {
    match el.attr(name) {
        Some(attr) => Some(attr.value.clone()),
        None => {
            report(
                file,
                el.pos,
                diags,
                "schema.missing-attr",
                format!("<{}> requires attribute '{name}'", el.name),
            );
            None
        }
    }
}

fn parse_u32_value(
    file: &str,
    pos: Pos,
    value: &str,
    what: &str,
    diags: &mut DiagnosticBag,
) -> Option<u32> {
    match value.trim().parse::<u32>() {
        Ok(parsed) if parsed >= 1 => Some(parsed),
        _ => {
            report(
                file,
                pos,
                diags,
                "schema.invalid-number",
                format!("{what} must be a positive integer, found '{value}'"),
            );
            None
        }
    }
}

fn parse_bool_value(
    file: &str,
    pos: Pos,
    value: &str,
    what: &str,
    diags: &mut DiagnosticBag,
) -> Option<bool> {
    match value.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => {
            report(
                file,
                pos,
                diags,
                "schema.invalid-bool",
                format!("{what} must be 'true' or 'false', found '{value}'"),
            );
            None
        }
    }
}

fn parse_field(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawField> {
    let pos = el.pos;
    check_attrs(
        file,
        el,
        &["name", "type", "optional", "min", "max", "default"],
        diags,
    );
    if !el.children.is_empty() {
        report(
            file,
            el.children[0].pos,
            diags,
            "schema.unexpected-element",
            "<field> cannot have child elements".to_string(),
        );
    }
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.attr("name").map_or(pos, |a| a.pos),
            diags,
            "schema.invalid-name",
            format!("invalid field name '{name}'"),
        );
        return None;
    }
    let type_text = require_attr(file, el, "type", diags)?;
    let optional = match el.attr("optional") {
        Some(attr) => parse_bool_value(file, attr.pos, &attr.value, "optional", diags)?,
        None => false,
    };
    Some(RawField {
        name,
        type_text,
        optional,
        min: el.attr("min").map(|a| a.value.clone()),
        max: el.attr("max").map(|a| a.value.clone()),
        default: el.attr("default").map(|a| a.value.clone()),
        pos,
    })
}

fn parse_migration(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawMigration> {
    check_attrs(file, el, &["from", "to"], diags);
    let from_text = require_attr(file, el, "from", diags)?;
    let to_text = require_attr(file, el, "to", diags)?;
    let from_pos = el.attr("from").map_or(el.pos, |attr| attr.pos);
    let to_pos = el.attr("to").map_or(el.pos, |attr| attr.pos);
    let from = parse_u32_value(file, from_pos, &from_text, "migrate from", diags)?;
    let to = parse_u32_value(file, to_pos, &to_text, "migrate to", diags)?;
    Some(RawMigration {
        from,
        to,
        pos: el.pos,
    })
}

fn parse_enum(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawEnum> {
    check_attrs(file, el, &["name", "width"], diags);
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.pos,
            diags,
            "schema.invalid-name",
            format!("invalid enum name '{name}'"),
        );
        return None;
    }
    let width = require_attr(file, el, "width", diags)?;
    let mut values = Vec::new();
    for child in &el.children {
        if child.name != "value" {
            report(
                file,
                child.pos,
                diags,
                "schema.unexpected-element",
                format!("unexpected <{}> in <enum>", child.name),
            );
            continue;
        }
        check_attrs(file, child, &["name", "value"], diags);
        let Some(value_name) = require_attr(file, child, "name", diags) else {
            continue;
        };
        if !is_ident(&value_name) {
            report(
                file,
                child.pos,
                diags,
                "schema.invalid-name",
                format!("invalid enum value name '{value_name}'"),
            );
            continue;
        }
        values.push(RawEnumValue {
            name: value_name,
            value: child.attr("value").map(|a| a.value.clone()),
            pos: child.pos,
        });
    }
    Some(RawEnum {
        name,
        width,
        values,
        pos: el.pos,
    })
}

fn parse_bitmask(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawBitmask> {
    check_attrs(file, el, &["name", "width"], diags);
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.pos,
            diags,
            "schema.invalid-name",
            format!("invalid bitmask name '{name}'"),
        );
        return None;
    }
    let width = require_attr(file, el, "width", diags)?;
    let mut values = Vec::new();
    for child in &el.children {
        if child.name != "value" {
            report(
                file,
                child.pos,
                diags,
                "schema.unexpected-element",
                format!("unexpected <{}> in <bitmask>", child.name),
            );
            continue;
        }
        check_attrs(file, child, &["name", "bit"], diags);
        let Some(value_name) = require_attr(file, child, "name", diags) else {
            continue;
        };
        if !is_ident(&value_name) {
            report(
                file,
                child.pos,
                diags,
                "schema.invalid-name",
                format!("invalid bitmask value name '{value_name}'"),
            );
            continue;
        }
        values.push(RawBitmaskValue {
            name: value_name,
            bit: child.attr("bit").map(|a| a.value.clone()),
            pos: child.pos,
        });
    }
    Some(RawBitmask {
        name,
        width,
        values,
        pos: el.pos,
    })
}

fn parse_struct(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawStruct> {
    check_attrs(file, el, &["name"], diags);
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.pos,
            diags,
            "schema.invalid-name",
            format!("invalid struct name '{name}'"),
        );
        return None;
    }
    let mut fields = Vec::new();
    for child in &el.children {
        if child.name != "field" {
            report(
                file,
                child.pos,
                diags,
                "schema.unexpected-element",
                format!("unexpected <{}> in <struct>", child.name),
            );
            continue;
        }
        if let Some(field) = parse_field(file, child, diags) {
            fields.push(field);
        }
    }
    Some(RawStruct {
        name,
        fields,
        pos: el.pos,
    })
}

fn parse_versioned_common(
    file: &str,
    el: &XmlElement,
    diags: &mut DiagnosticBag,
) -> Option<(String, u32, Vec<RawField>, Vec<RawMigration>)> {
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.pos,
            diags,
            "schema.invalid-name",
            format!("invalid type name '{name}'"),
        );
        return None;
    }
    let version_text = require_attr(file, el, "version", diags)?;
    let version_pos = el.attr("version").map_or(el.pos, |attr| attr.pos);
    let version = parse_u32_value(file, version_pos, &version_text, "version", diags)?;
    let mut fields = Vec::new();
    let mut migrations = Vec::new();
    for child in &el.children {
        match child.name.as_str() {
            "field" => {
                if let Some(field) = parse_field(file, child, diags) {
                    fields.push(field);
                }
            }
            "migrate" => {
                if let Some(migration) = parse_migration(file, child, diags) {
                    migrations.push(migration);
                }
            }
            other => {
                report(
                    file,
                    child.pos,
                    diags,
                    "schema.unexpected-element",
                    format!("unexpected <{other}> in <{}>", el.name),
                );
            }
        }
    }
    Some((name, version, fields, migrations))
}

fn parse_component(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawComponent> {
    check_attrs(file, el, &["name", "version", "derived"], diags);
    let derived = match el.attr("derived") {
        Some(attr) => parse_bool_value(file, attr.pos, &attr.value, "derived", diags)?,
        None => false,
    };
    let (name, version, fields, migrations) = parse_versioned_common(file, el, diags)?;
    Some(RawComponent {
        name,
        version,
        derived,
        fields,
        migrations,
        pos: el.pos,
    })
}

fn parse_node(file: &str, el: &XmlElement, diags: &mut DiagnosticBag) -> Option<RawNode> {
    check_attrs(file, el, &["name", "version"], diags);
    let name = require_attr(file, el, "name", diags)?;
    if !is_ident(&name) {
        report(
            file,
            el.pos,
            diags,
            "schema.invalid-name",
            format!("invalid node type name '{name}'"),
        );
        return None;
    }
    let version_text = require_attr(file, el, "version", diags)?;
    let version_pos = el.attr("version").map_or(el.pos, |attr| attr.pos);
    let version = parse_u32_value(file, version_pos, &version_text, "version", diags)?;
    let mut fields = Vec::new();
    let mut uses = Vec::new();
    let mut children_allow = Vec::new();
    let mut migrations = Vec::new();
    for child in &el.children {
        match child.name.as_str() {
            "field" => {
                check_attrs(file, child, &["name", "type"], diags);
                let Some(field_name) = require_attr(file, child, "name", diags) else {
                    continue;
                };
                let Some(type_text) = require_attr(file, child, "type", diags) else {
                    continue;
                };
                if !is_ident(&field_name) {
                    report(
                        file,
                        child.pos,
                        diags,
                        "schema.invalid-name",
                        format!("invalid node field name '{field_name}'"),
                    );
                    continue;
                }
                fields.push(RawNodeField {
                    name: field_name,
                    type_text,
                    pos: child.pos,
                });
            }
            "uses" => {
                let Some(component) = child.attr("component").map(|a| a.value.clone()) else {
                    report(
                        file,
                        child.pos,
                        diags,
                        "schema.missing-attr",
                        "<uses> requires attribute 'component'".to_string(),
                    );
                    continue;
                };
                let expose: Vec<String> = child
                    .attr("expose")
                    .map(|a| {
                        a.value
                            .split_whitespace()
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut overrides = Vec::new();
                for attr in &child.attrs {
                    if matches!(attr.name.as_str(), "component" | "expose") {
                        continue;
                    }
                    overrides.push((attr.name.clone(), attr.value.clone(), attr.pos));
                }
                uses.push(RawNodeUse {
                    component,
                    expose,
                    overrides,
                    pos: child.pos,
                });
            }
            "children" => {
                check_attrs(file, child, &["allow"], diags);
                let Some(allow) = child.attr("allow") else {
                    report(
                        file,
                        child.pos,
                        diags,
                        "schema.missing-attr",
                        "<children> requires attribute 'allow'".to_string(),
                    );
                    continue;
                };
                for token in allow.value.split_whitespace() {
                    if token.is_empty() {
                        continue;
                    }
                    children_allow.push(token.to_string());
                }
            }
            "migrate" => {
                check_attrs(file, child, &["from", "to"], diags);
                if let Some(migration) = parse_migration(file, child, diags) {
                    migrations.push(migration);
                }
            }
            other => {
                report(
                    file,
                    child.pos,
                    diags,
                    "schema.unexpected-element",
                    format!("unexpected <{other}> in <node>"),
                );
            }
        }
    }
    Some(RawNode {
        name,
        version,
        fields,
        uses,
        children_allow,
        migrations,
        pos: el.pos,
    })
}

/// Parse a root `<schema>` element into a raw module.
pub(crate) fn parse_module(
    file: &str,
    root: &XmlElement,
    diags: &mut DiagnosticBag,
) -> Option<RawModule> {
    if root.name != "schema" {
        report(
            file,
            root.pos,
            diags,
            "schema.root",
            format!("root element must be <schema>, found <{}>", root.name),
        );
        return None;
    }
    check_attrs(file, root, &["module", "version"], diags);
    let name = require_attr(file, root, "module", diags)?;
    if !is_module_id(&name) {
        report(
            file,
            root.pos,
            diags,
            "schema.invalid-module",
            format!("invalid module identifier '{name}'"),
        );
        return None;
    }
    let version = match root.attr("version") {
        Some(attr) => parse_u32_value(file, attr.pos, &attr.value, "module version", diags)?,
        None => 1,
    };
    let mut imports = Vec::new();
    let mut enums = Vec::new();
    let mut bitmasks = Vec::new();
    let mut structs = Vec::new();
    let mut components = Vec::new();
    let mut nodes = Vec::new();
    for child in &root.children {
        match child.name.as_str() {
            "import" => {
                check_attrs(file, child, &["module", "version"], diags);
                let Some(import_module) = require_attr(file, child, "module", diags) else {
                    continue;
                };
                if !is_module_id(&import_module) {
                    report(
                        file,
                        child.pos,
                        diags,
                        "schema.invalid-module",
                        format!("invalid imported module identifier '{import_module}'"),
                    );
                    continue;
                }
                let Some(version_text) = require_attr(file, child, "version", diags) else {
                    continue;
                };
                let version_pos = child.attr("version").map_or(child.pos, |attr| attr.pos);
                let Some(import_version) =
                    parse_u32_value(file, version_pos, &version_text, "import version", diags)
                else {
                    continue;
                };
                imports.push(RawImport {
                    module: import_module,
                    version: import_version,
                    pos: child.pos,
                });
            }
            "enum" => {
                if let Some(value) = parse_enum(file, child, diags) {
                    enums.push(value);
                }
            }
            "bitmask" => {
                if let Some(value) = parse_bitmask(file, child, diags) {
                    bitmasks.push(value);
                }
            }
            "struct" => {
                if let Some(value) = parse_struct(file, child, diags) {
                    structs.push(value);
                }
            }
            "component" => {
                if let Some(value) = parse_component(file, child, diags) {
                    components.push(value);
                }
            }
            "node" => {
                if let Some(value) = parse_node(file, child, diags) {
                    nodes.push(value);
                }
            }
            other => {
                report(
                    file,
                    child.pos,
                    diags,
                    "schema.unexpected-element",
                    format!("unexpected <{other}> in <schema>"),
                );
            }
        }
    }
    Some(RawModule {
        name,
        version,
        file: file.to_string(),
        pos: root.pos,
        imports,
        enums,
        bitmasks,
        structs,
        components,
        nodes,
    })
}
