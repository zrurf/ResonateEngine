use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use resonate_schemas::diagnostic::DiagnosticBag;
use resonate_schemas::xml::{XmlElement, parse_document};
use serde::{Deserialize, Serialize};

use super::{MaterialError, MaterialSampler};

/// Reference from a material to its shader model/module contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialShaderRef {
    pub model: String,
    #[serde(default)]
    pub module: Option<String>,
}

/// Scalar or resource type of a material parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialParameterType {
    Scalar,
    Bool,
    Int,
    Float2,
    Float3,
    Float4,
    Color,
    Texture,
    Sampler,
}

impl MaterialParameterType {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "scalar" => Some(Self::Scalar),
            "bool" => Some(Self::Bool),
            "int" => Some(Self::Int),
            "float2" => Some(Self::Float2),
            "float3" => Some(Self::Float3),
            "float4" => Some(Self::Float4),
            "color" => Some(Self::Color),
            "texture" => Some(Self::Texture),
            "sampler" => Some(Self::Sampler),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float2 => "float2",
            Self::Float3 => "float3",
            Self::Float4 => "float4",
            Self::Color => "color",
            Self::Texture => "texture",
            Self::Sampler => "sampler",
        }
    }
}

/// Parsed runtime parameter value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialValue {
    Scalar(f32),
    Bool(bool),
    Int(i32),
    Float2([f32; 2]),
    Float3([f32; 3]),
    Float4([f32; 4]),
    Color([f32; 4]),
    Resource(String),
    Sampler(MaterialSampler),
}

/// One declared material parameter with its default value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialParameter {
    pub kind: MaterialParameterType,
    pub value: MaterialValue,
}

/// Fixed-function blend classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialBlendMode {
    #[default]
    Opaque,
    Alpha,
    Additive,
    Premultiplied,
}

impl MaterialBlendMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "opaque" => Some(Self::Opaque),
            "alpha" => Some(Self::Alpha),
            "additive" => Some(Self::Additive),
            "premultiplied" => Some(Self::Premultiplied),
            _ => None,
        }
    }
}

/// Fixed-function face culling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialCullMode {
    #[default]
    Back,
    Front,
    None,
}

impl MaterialCullMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "back" => Some(Self::Back),
            "front" => Some(Self::Front),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// Fixed-function material render state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialRenderState {
    pub blend: MaterialBlendMode,
    pub cull: MaterialCullMode,
    pub depth_test: bool,
    pub depth_write: bool,
}

impl Default for MaterialRenderState {
    fn default() -> Self {
        Self {
            blend: MaterialBlendMode::Opaque,
            cull: MaterialCullMode::Back,
            depth_test: true,
            depth_write: true,
        }
    }
}

/// Parsed `.rmat` material definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialDefinition {
    pub name: String,
    pub version: u32,
    pub shader: MaterialShaderRef,
    #[serde(default)]
    pub static_features: BTreeMap<String, String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, MaterialParameter>,
    #[serde(default)]
    pub render_state: MaterialRenderState,
}

impl MaterialDefinition {
    pub fn validate(&self) -> Result<(), MaterialError> {
        if self.name.is_empty() {
            return Err(MaterialError::Artifact(
                "material name must not be empty".to_string(),
            ));
        }
        if self.version == 0 {
            return Err(MaterialError::Artifact(
                "material version must be positive".to_string(),
            ));
        }
        if self.shader.model.is_empty() {
            return Err(MaterialError::Artifact(
                "material shader model must not be empty".to_string(),
            ));
        }
        for (name, parameter) in &self.parameters {
            validate_parameter_value(name, parameter)?;
        }
        if self.render_state.depth_write && !self.render_state.depth_test {
            return Err(MaterialError::Artifact(
                "material render state cannot enable depth_write while depth_test is disabled"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// Parse a `.rmat` XML document from a string.
pub fn parse_material_str(file: &str, text: &str) -> Result<MaterialDefinition, MaterialError> {
    let mut diagnostics = DiagnosticBag::new();
    let root = parse_document(file, text, &mut diagnostics).ok_or_else(|| {
        let rendered = diagnostics
            .into_sorted_vec()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        MaterialError::Xml(rendered)
    })?;
    parse_root(&root)
}

/// Read and parse a `.rmat` XML file.
pub fn parse_material_xml_file(path: &Path) -> Result<MaterialDefinition, MaterialError> {
    let text = fs::read_to_string(path).map_err(|error| MaterialError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    parse_material_str(&path.display().to_string(), &text)
}

fn parse_root(root: &XmlElement) -> Result<MaterialDefinition, MaterialError> {
    if root.name != "material" {
        return Err(validation_error(
            root,
            "material.unknown-root",
            format!("expected root element <material>, found <{}>", root.name),
        ));
    }
    check_attrs(root, &["name", "version"])?;
    let name = required_attr(root, "name", "material.missing-attribute")?;
    if name.is_empty() {
        return Err(validation_error(
            root,
            "material.invalid-name",
            "material name must not be empty",
        ));
    }
    let version_text = required_attr(root, "version", "material.missing-attribute")?;
    let version = version_text.parse::<u32>().map_err(|_| {
        validation_error(
            root,
            "material.invalid-version",
            format!("invalid material version '{version_text}'"),
        )
    })?;
    if version == 0 {
        return Err(validation_error(
            root,
            "material.invalid-version",
            "material version must be positive",
        ));
    }

    let mut shader = None;
    let mut static_features = BTreeMap::new();
    let mut parameters = BTreeMap::new();
    let mut render_state = None;
    let mut parameters_seen = false;
    for child in &root.children {
        match child.name.as_str() {
            "shader" => {
                if shader.is_some() {
                    return Err(validation_error(
                        child,
                        "material.duplicate-shader",
                        "material must declare exactly one <shader> element",
                    ));
                }
                shader = Some(parse_shader(child)?);
            }
            "static" => {
                check_attrs(child, &["name", "value"])?;
                ensure_no_children(child)?;
                let key = required_attr(child, "name", "material.missing-attribute")?;
                let value = required_attr(child, "value", "material.missing-attribute")?;
                if key.is_empty() {
                    return Err(validation_error(
                        child,
                        "material.invalid-static",
                        "static feature name must not be empty",
                    ));
                }
                if value.is_empty() {
                    return Err(validation_error(
                        child,
                        "material.invalid-static",
                        format!("static feature '{key}' value must not be empty"),
                    ));
                }
                if static_features
                    .insert(key.to_string(), value.to_string())
                    .is_some()
                {
                    return Err(validation_error(
                        child,
                        "material.duplicate-static",
                        format!("duplicate static feature '{key}'"),
                    ));
                }
            }
            "parameters" => {
                if parameters_seen {
                    return Err(validation_error(
                        child,
                        "material.duplicate-parameters",
                        "material must contain at most one <parameters> element",
                    ));
                }
                parameters_seen = true;
                check_attrs(child, &[])?;
                for parameter_element in &child.children {
                    let (parameter_name, parameter) = parse_parameter(parameter_element)?;
                    if parameters
                        .insert(parameter_name.clone(), parameter)
                        .is_some()
                    {
                        return Err(validation_error(
                            parameter_element,
                            "material.duplicate-parameter",
                            format!("duplicate material parameter '{parameter_name}'"),
                        ));
                    }
                }
            }
            "render_state" => {
                if render_state.is_some() {
                    return Err(validation_error(
                        child,
                        "material.duplicate-render-state",
                        "material must contain at most one <render_state> element",
                    ));
                }
                render_state = Some(parse_render_state(child)?);
            }
            other => {
                return Err(validation_error(
                    child,
                    "material.unknown-element",
                    format!("unknown material element <{other}>"),
                ));
            }
        }
    }
    let shader = shader.ok_or_else(|| {
        validation_error(
            root,
            "material.missing-shader",
            "material must declare a <shader> element",
        )
    })?;
    let definition = MaterialDefinition {
        name: name.to_string(),
        version,
        shader,
        static_features,
        parameters,
        render_state: render_state.unwrap_or_default(),
    };
    definition
        .validate()
        .map_err(|error| MaterialError::Artifact(error.to_string()))?;
    Ok(definition)
}

fn parse_shader(element: &XmlElement) -> Result<MaterialShaderRef, MaterialError> {
    check_attrs(element, &["model", "module"])?;
    ensure_no_children(element)?;
    let model = required_attr(element, "model", "material.missing-attribute")?;
    if model.is_empty() {
        return Err(validation_error(
            element,
            "material.invalid-shader",
            "shader model must not be empty",
        ));
    }
    let module = element
        .attr("module")
        .map(|attr| attr.value.clone())
        .filter(|value| !value.is_empty());
    if element.attr("module").is_some() && module.is_none() {
        return Err(validation_error(
            element,
            "material.invalid-shader",
            "shader module reference must not be empty",
        ));
    }
    Ok(MaterialShaderRef {
        model: model.to_string(),
        module,
    })
}

fn parse_parameter(element: &XmlElement) -> Result<(String, MaterialParameter), MaterialError> {
    if element.name != "parameter" {
        return Err(validation_error(
            element,
            "material.unknown-element",
            format!("expected <parameter>, found <{}>", element.name),
        ));
    }
    let name = required_attr(element, "name", "material.missing-attribute")?;
    let type_text = required_attr(element, "type", "material.missing-attribute")?;
    if name.is_empty() {
        return Err(validation_error(
            element,
            "material.invalid-parameter",
            "parameter name must not be empty",
        ));
    }
    let kind = MaterialParameterType::parse(type_text).ok_or_else(|| {
        validation_error(
            element,
            "material.invalid-parameter",
            format!("unknown parameter type '{type_text}'"),
        )
    })?;
    if kind == MaterialParameterType::Sampler {
        return parse_sampler_parameter(element, name);
    }
    check_attrs(element, &["name", "type", "value"])?;
    ensure_no_children(element)?;
    let value_text = required_attr(element, "value", "material.missing-attribute")?;
    let value = parse_value(element, kind, value_text)?;
    Ok((name.to_string(), MaterialParameter { kind, value }))
}

fn parse_sampler_parameter(
    element: &XmlElement,
    name: &str,
) -> Result<(String, MaterialParameter), MaterialError> {
    if !element.children.is_empty() {
        if element.attr("value").is_some() {
            return Err(validation_error(
                element,
                "material.invalid-sampler",
                "sampler parameter cannot combine a value attribute with a <sampler> element",
            ));
        }
        check_attrs(element, &["name", "type"])?;
        if element.children.len() != 1 || element.children[0].name != "sampler" {
            return Err(validation_error(
                element,
                "material.invalid-sampler",
                "sampler parameter accepts exactly one child <sampler> element",
            ));
        }
        let sampler = parse_sampler_element(&element.children[0])?;
        return Ok((
            name.to_string(),
            MaterialParameter {
                kind: MaterialParameterType::Sampler,
                value: MaterialValue::Sampler(sampler),
            },
        ));
    }
    check_attrs(element, &["name", "type", "value"])?;
    let value_text = required_attr(element, "value", "material.missing-attribute")?;
    let trimmed = value_text.trim();
    if trimmed.is_empty() {
        return Err(validation_error(
            element,
            "material.invalid-sampler",
            "sampler parameter value must not be empty",
        ));
    }
    let sampler = MaterialSampler::from_preset(trimmed).ok_or_else(|| {
        validation_error(
            element,
            "material.invalid-sampler",
            format!(
                "unknown sampler preset '{trimmed}'; use a structured <sampler> element or nearest/linear with optional _clamp/_repeat/_mirror"
            ),
        )
    })?;
    Ok((
        name.to_string(),
        MaterialParameter {
            kind: MaterialParameterType::Sampler,
            value: MaterialValue::Sampler(sampler),
        },
    ))
}

fn parse_sampler_element(element: &XmlElement) -> Result<MaterialSampler, MaterialError> {
    if element.name != "sampler" {
        return Err(validation_error(
            element,
            "material.unknown-element",
            format!("expected <sampler>, found <{}>", element.name),
        ));
    }
    ensure_no_children(element)?;
    check_attrs(
        element,
        &[
            "mag_filter",
            "min_filter",
            "mipmap_filter",
            "address_u",
            "address_v",
            "address_w",
            "compare",
            "border_color",
            "max_anisotropy",
            "lod_min_clamp",
            "lod_max_clamp",
        ],
    )?;
    let mut sampler = MaterialSampler::default();
    for attr in &element.attrs {
        let value = attr.value.trim();
        match attr.name.as_str() {
            "mag_filter" => {
                sampler.mag_filter = super::MaterialFilterMode::parse(value).ok_or_else(|| {
                    invalid_sampler_attr(element, &attr.name, value, "nearest or linear")
                })?;
            }
            "min_filter" => {
                sampler.min_filter = super::MaterialFilterMode::parse(value).ok_or_else(|| {
                    invalid_sampler_attr(element, &attr.name, value, "nearest or linear")
                })?;
            }
            "mipmap_filter" => {
                sampler.mipmap_filter =
                    super::MaterialFilterMode::parse(value).ok_or_else(|| {
                        invalid_sampler_attr(element, &attr.name, value, "nearest or linear")
                    })?;
            }
            "address_u" => {
                sampler.address_u = super::MaterialAddressMode::parse(value).ok_or_else(|| {
                    invalid_sampler_attr(
                        element,
                        &attr.name,
                        value,
                        "clamp_to_edge, repeat, mirror_repeat, or clamp_to_border",
                    )
                })?;
            }
            "address_v" => {
                sampler.address_v = super::MaterialAddressMode::parse(value).ok_or_else(|| {
                    invalid_sampler_attr(
                        element,
                        &attr.name,
                        value,
                        "clamp_to_edge, repeat, mirror_repeat, or clamp_to_border",
                    )
                })?;
            }
            "address_w" => {
                sampler.address_w = super::MaterialAddressMode::parse(value).ok_or_else(|| {
                    invalid_sampler_attr(
                        element,
                        &attr.name,
                        value,
                        "clamp_to_edge, repeat, mirror_repeat, or clamp_to_border",
                    )
                })?;
            }
            "compare" => {
                sampler.compare = if value.eq_ignore_ascii_case("none") {
                    None
                } else {
                    Some(super::MaterialCompareOp::parse(value).ok_or_else(|| {
                        invalid_sampler_attr(
                            element,
                            &attr.name,
                            value,
                            "none, never, less, equal, less_equal, greater, not_equal, greater_equal, or always",
                        )
                    })?)
                };
            }
            "border_color" => {
                sampler.border_color =
                    super::MaterialBorderColor::parse(value).ok_or_else(|| {
                        invalid_sampler_attr(
                            element,
                            &attr.name,
                            value,
                            "transparent_black, opaque_black, or opaque_white",
                        )
                    })?;
            }
            "max_anisotropy" => {
                sampler.max_anisotropy = value.parse::<u8>().map_err(|_| {
                    invalid_sampler_attr(element, &attr.name, value, "an integer in 1..=16")
                })?;
            }
            "lod_min_clamp" => {
                sampler.lod_min_clamp = value.parse::<f32>().map_err(|_| {
                    invalid_sampler_attr(element, &attr.name, value, "a finite float")
                })?;
            }
            "lod_max_clamp" => {
                sampler.lod_max_clamp = value.parse::<f32>().map_err(|_| {
                    invalid_sampler_attr(element, &attr.name, value, "a finite float")
                })?;
            }
            _ => unreachable!("unknown sampler attributes were rejected by check_attrs"),
        }
    }
    if let Some(message) = sampler.validation_message() {
        return Err(validation_error(
            element,
            "material.invalid-sampler",
            message,
        ));
    }
    Ok(sampler)
}

fn invalid_sampler_attr(
    element: &XmlElement,
    name: &str,
    value: &str,
    expected: &str,
) -> MaterialError {
    validation_error(
        element,
        "material.invalid-sampler",
        format!("invalid sampler attribute '{name}' value '{value}'; expected {expected}"),
    )
}

fn parse_value(
    element: &XmlElement,
    kind: MaterialParameterType,
    text: &str,
) -> Result<MaterialValue, MaterialError> {
    let trimmed = text.trim();
    match kind {
        MaterialParameterType::Scalar => {
            let value = parse_f32(element, trimmed)?;
            Ok(MaterialValue::Scalar(value))
        }
        MaterialParameterType::Bool => match trimmed {
            "true" => Ok(MaterialValue::Bool(true)),
            "false" => Ok(MaterialValue::Bool(false)),
            _ => Err(validation_error(
                element,
                "material.invalid-parameter",
                format!("invalid bool value '{trimmed}'"),
            )),
        },
        MaterialParameterType::Int => {
            let value = trimmed.parse::<i32>().map_err(|_| {
                validation_error(
                    element,
                    "material.invalid-parameter",
                    format!("invalid int value '{trimmed}'"),
                )
            })?;
            Ok(MaterialValue::Int(value))
        }
        MaterialParameterType::Float2 => {
            let values = parse_components(element, trimmed, 2)?;
            Ok(MaterialValue::Float2([values[0], values[1]]))
        }
        MaterialParameterType::Float3 => {
            let values = parse_components(element, trimmed, 3)?;
            Ok(MaterialValue::Float3([values[0], values[1], values[2]]))
        }
        MaterialParameterType::Float4 => {
            let values = parse_components(element, trimmed, 4)?;
            Ok(MaterialValue::Float4([
                values[0], values[1], values[2], values[3],
            ]))
        }
        MaterialParameterType::Color => {
            let values = parse_components(element, trimmed, 4)?;
            Ok(MaterialValue::Color([
                values[0], values[1], values[2], values[3],
            ]))
        }
        MaterialParameterType::Texture => {
            if trimmed.is_empty() {
                return Err(validation_error(
                    element,
                    "material.invalid-parameter",
                    "resource parameter value must not be empty",
                ));
            }
            Ok(MaterialValue::Resource(trimmed.to_string()))
        }
        MaterialParameterType::Sampler => Err(validation_error(
            element,
            "material.invalid-sampler",
            "sampler parameter values must use a <sampler> element or preset shorthand",
        )),
    }
}

fn parse_f32(element: &XmlElement, text: &str) -> Result<f32, MaterialError> {
    let value = text.parse::<f32>().map_err(|_| {
        validation_error(
            element,
            "material.invalid-parameter",
            format!("invalid float value '{text}'"),
        )
    })?;
    if !value.is_finite() {
        return Err(validation_error(
            element,
            "material.invalid-parameter",
            format!("non-finite float value '{text}'"),
        ));
    }
    Ok(value)
}

fn parse_components(
    element: &XmlElement,
    text: &str,
    expected: usize,
) -> Result<Vec<f32>, MaterialError> {
    let mut values = Vec::new();
    for part in text.split(|c: char| c == ',' || c.is_whitespace()) {
        if part.is_empty() {
            continue;
        }
        values.push(parse_f32(element, part)?);
    }
    if values.len() != expected {
        return Err(validation_error(
            element,
            "material.invalid-parameter",
            format!(
                "expected {expected} float components, found {} in '{text}'",
                values.len()
            ),
        ));
    }
    Ok(values)
}

fn parse_render_state(element: &XmlElement) -> Result<MaterialRenderState, MaterialError> {
    ensure_no_children(element)?;
    check_attrs(element, &["blend", "cull", "depth_test", "depth_write"])?;
    let mut state = MaterialRenderState::default();
    for attr in &element.attrs {
        match attr.name.as_str() {
            "blend" => {
                state.blend = MaterialBlendMode::parse(&attr.value).ok_or_else(|| {
                    validation_error(
                        element,
                        "material.invalid-render-state",
                        format!("unknown blend mode '{}'", attr.value),
                    )
                })?;
            }
            "cull" => {
                state.cull = MaterialCullMode::parse(&attr.value).ok_or_else(|| {
                    validation_error(
                        element,
                        "material.invalid-render-state",
                        format!("unknown cull mode '{}'", attr.value),
                    )
                })?;
            }
            "depth_test" => state.depth_test = parse_bool_attr(element, &attr.name, &attr.value)?,
            "depth_write" => state.depth_write = parse_bool_attr(element, &attr.name, &attr.value)?,
            _ => {}
        }
    }
    if state.depth_write && !state.depth_test {
        return Err(validation_error(
            element,
            "material.invalid-render-state",
            "depth_write requires depth_test to be enabled",
        ));
    }
    Ok(state)
}

fn parse_bool_attr(element: &XmlElement, name: &str, value: &str) -> Result<bool, MaterialError> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(validation_error(
            element,
            "material.invalid-render-state",
            format!("render_state attribute '{name}' must be true or false"),
        )),
    }
}

fn check_attrs(element: &XmlElement, allowed: &[&str]) -> Result<(), MaterialError> {
    for attr in &element.attrs {
        if !allowed.contains(&attr.name.as_str()) {
            return Err(validation_error(
                element,
                "material.unknown-attribute",
                format!("unknown attribute '{}' on <{}>", attr.name, element.name),
            ));
        }
    }
    Ok(())
}

fn ensure_no_children(element: &XmlElement) -> Result<(), MaterialError> {
    if let Some(child) = element.children.first() {
        return Err(validation_error(
            child,
            "material.unknown-element",
            format!(
                "unexpected child <{}> inside <{}>",
                child.name, element.name
            ),
        ));
    }
    Ok(())
}

fn required_attr<'a>(
    element: &'a XmlElement,
    name: &str,
    code: &str,
) -> Result<&'a str, MaterialError> {
    element
        .attr(name)
        .map(|attr| attr.value.as_str())
        .ok_or_else(|| {
            validation_error(
                element,
                code,
                format!("missing required attribute '{name}' on <{}>", element.name),
            )
        })
}

fn validation_error(element: &XmlElement, code: &str, message: impl Into<String>) -> MaterialError {
    MaterialError::Validation {
        line: element.pos.line,
        column: element.pos.column,
        code: code.to_string(),
        message: message.into(),
    }
}

fn validate_parameter_value(
    name: &str,
    parameter: &MaterialParameter,
) -> Result<(), MaterialError> {
    let matches = match (parameter.kind, &parameter.value) {
        (MaterialParameterType::Scalar, MaterialValue::Scalar(_)) => true,
        (MaterialParameterType::Bool, MaterialValue::Bool(_)) => true,
        (MaterialParameterType::Int, MaterialValue::Int(_)) => true,
        (MaterialParameterType::Float2, MaterialValue::Float2(_)) => true,
        (MaterialParameterType::Float3, MaterialValue::Float3(_)) => true,
        (MaterialParameterType::Float4, MaterialValue::Float4(_)) => true,
        (MaterialParameterType::Color, MaterialValue::Color(_)) => true,
        (MaterialParameterType::Texture, MaterialValue::Resource(value)) => !value.is_empty(),
        (MaterialParameterType::Sampler, MaterialValue::Sampler(sampler)) => {
            if let Some(message) = sampler.validation_message() {
                return Err(MaterialError::Artifact(format!(
                    "material parameter '{name}' has an invalid sampler: {message}"
                )));
            }
            true
        }
        _ => false,
    };
    if !matches {
        return Err(MaterialError::Artifact(format!(
            "material parameter '{name}' value does not match type '{}'",
            parameter.kind.as_str()
        )));
    }
    let finite = match &parameter.value {
        MaterialValue::Scalar(value) => value.is_finite(),
        MaterialValue::Float2(values) => values.iter().all(|value| value.is_finite()),
        MaterialValue::Float3(values) => values.iter().all(|value| value.is_finite()),
        MaterialValue::Float4(values) | MaterialValue::Color(values) => {
            values.iter().all(|value| value.is_finite())
        }
        MaterialValue::Bool(_)
        | MaterialValue::Int(_)
        | MaterialValue::Resource(_)
        | MaterialValue::Sampler(_) => true,
    };
    if !finite {
        return Err(MaterialError::Artifact(format!(
            "material parameter '{name}' contains a non-finite float"
        )));
    }
    Ok(())
}

impl MaterialParameterType {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Scalar => 0,
            Self::Bool => 1,
            Self::Int => 2,
            Self::Float2 => 3,
            Self::Float3 => 4,
            Self::Float4 => 5,
            Self::Color => 6,
            Self::Texture => 7,
            Self::Sampler => 8,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Scalar),
            1 => Some(Self::Bool),
            2 => Some(Self::Int),
            3 => Some(Self::Float2),
            4 => Some(Self::Float3),
            5 => Some(Self::Float4),
            6 => Some(Self::Color),
            7 => Some(Self::Texture),
            8 => Some(Self::Sampler),
            _ => None,
        }
    }
}

impl MaterialBlendMode {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Opaque => 0,
            Self::Alpha => 1,
            Self::Additive => 2,
            Self::Premultiplied => 3,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Opaque),
            1 => Some(Self::Alpha),
            2 => Some(Self::Additive),
            3 => Some(Self::Premultiplied),
            _ => None,
        }
    }
}

impl MaterialCullMode {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Back => 0,
            Self::Front => 1,
            Self::None => 2,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Back),
            1 => Some(Self::Front),
            2 => Some(Self::None),
            _ => None,
        }
    }
}
