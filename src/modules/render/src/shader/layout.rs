use std::collections::BTreeMap;

use serde_json::Value;
use thiserror::Error;

use super::artifact::{
    BindingArtifact, BindingKindArtifact, ParameterBlockArtifact, ParameterFieldArtifact,
    PushConstantArtifact, ShaderLayoutArtifact, ShaderStageKind,
};

/// Errors from parsing Slang reflection JSON into an RHI binding layout.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShaderLayoutError {
    #[error("invalid Slang reflection JSON: {0}")]
    InvalidJson(String),
    #[error("Slang reflection is missing '{0}'")]
    MissingField(String),
    #[error("unsupported Slang binding kind '{0}'")]
    UnsupportedBindingKind(String),
    #[error("unsupported Slang reflection type '{0}'")]
    UnsupportedType(String),
    #[error("invalid Slang layout: {0}")]
    InvalidLayout(String),
}

/// Parse the reflection JSON emitted by `slangc -reflection-json` for one
/// entry point into an RHI binding/push-constant/parameter-block layout.
pub fn parse_slang_reflection(
    reflection_json: &str,
    stage: ShaderStageKind,
) -> Result<ShaderLayoutArtifact, ShaderLayoutError> {
    let reflection: Value = serde_json::from_str(reflection_json)
        .map_err(|error| ShaderLayoutError::InvalidJson(error.to_string()))?;
    let parameters = reflection
        .get("parameters")
        .and_then(Value::as_array)
        .ok_or_else(|| ShaderLayoutError::MissingField("parameters".to_string()))?;

    let mut bindings = Vec::new();
    let mut push_constants = Vec::new();
    let mut parameter_blocks = Vec::new();
    for parameter in parameters {
        let name = parameter
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ShaderLayoutError::MissingField("parameter.name".to_string()))?;
        let binding = parameter
            .get("binding")
            .ok_or_else(|| ShaderLayoutError::MissingField("parameter.binding".to_string()))?;
        let binding_kind = binding
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| ShaderLayoutError::MissingField("parameter.binding.kind".to_string()))?;
        let ty = parameter
            .get("type")
            .ok_or_else(|| ShaderLayoutError::MissingField("parameter.type".to_string()))?;
        match binding_kind {
            "subElementRegisterSpace" => {
                let group = binding
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        ShaderLayoutError::MissingField("parameter.binding.index".to_string())
                    })? as u32;
                parse_parameter_block(
                    name,
                    group,
                    ty,
                    stage,
                    &mut bindings,
                    &mut parameter_blocks,
                )?;
            }
            "descriptorTableSlot" => {
                let group = binding.get("space").and_then(Value::as_u64).unwrap_or(0) as u32;
                let slot = binding
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        ShaderLayoutError::MissingField("parameter.binding.index".to_string())
                    })? as u32;
                let (kind, count) = descriptor_info(ty)?;
                bindings.push(BindingArtifact {
                    group,
                    binding: slot,
                    kind,
                    stages: vec![stage],
                    count,
                    dynamic_offset: false,
                    partially_bound: false,
                    name: name.to_string(),
                });
            }
            "pushConstantBuffer" => {
                let size = uniform_size(ty)
                    .or_else(|| uniform_size(ty.get("elementType").unwrap_or(ty)))
                    .ok_or_else(|| {
                        ShaderLayoutError::InvalidLayout(format!(
                            "push constant parameter '{name}' has no uniform size"
                        ))
                    })?;
                push_constants.push(PushConstantArtifact {
                    stages: vec![stage],
                    offset: 0,
                    size,
                });
            }
            other => {
                return Err(ShaderLayoutError::UnsupportedBindingKind(other.to_string()));
            }
        }
    }

    bindings.sort_by_key(|binding| (binding.group, binding.binding));
    push_constants.sort_by_key(|range| (range.offset, range.size));
    parameter_blocks.sort_by(|left, right| {
        (left.group, left.name.as_str()).cmp(&(right.group, right.name.as_str()))
    });

    let mut seen = BTreeMap::new();
    for binding in &bindings {
        if let Some(previous) = seen.insert((binding.group, binding.binding), binding.name.as_str())
        {
            return Err(ShaderLayoutError::InvalidLayout(format!(
                "reflection contains duplicate physical binding ({}, {}) for '{}' and '{}'",
                binding.group, binding.binding, previous, binding.name
            )));
        }
    }

    let layout = ShaderLayoutArtifact {
        bindings,
        push_constants,
        parameter_blocks,
    };
    layout
        .validate()
        .map_err(|error| ShaderLayoutError::InvalidLayout(error.to_string()))?;
    Ok(layout)
}

/// Parse a thread-group size for a compute entry point, if present.
pub fn parse_workgroup_size(reflection_json: &Value, entry_point: &str) -> Option<[u32; 3]> {
    let entries = reflection_json.get("entryPoints")?.as_array()?;
    let entry = entries
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(entry_point))
        .or_else(|| entries.first())?;
    let size = entry.get("threadGroupSize")?.as_array()?;
    if size.len() < 3 {
        return None;
    }
    let x = size.first()?.as_u64()? as u32;
    let y = size.get(1)?.as_u64()? as u32;
    let z = size.get(2)?.as_u64()? as u32;
    Some([x, y, z])
}

fn parse_parameter_block(
    name: &str,
    group: u32,
    ty: &Value,
    stage: ShaderStageKind,
    bindings: &mut Vec<BindingArtifact>,
    parameter_blocks: &mut Vec<ParameterBlockArtifact>,
) -> Result<(), ShaderLayoutError> {
    if ty.get("kind").and_then(Value::as_str) != Some("parameterBlock") {
        return Err(ShaderLayoutError::UnsupportedType(format!(
            "expected parameterBlock for '{name}'"
        )));
    }
    let element = ty
        .get("elementType")
        .ok_or_else(|| ShaderLayoutError::MissingField("elementType".to_string()))?;
    let auto_uniform_binding =
        find_descriptor_table_slot(ty.get("containerVarLayout").unwrap_or(&Value::Null));
    let (size_bytes, alignment) = uniform_size_and_alignment(element)
        .or_else(|| {
            let (size, alignment) =
                uniform_binding_layout(ty.get("elementVarLayout").unwrap_or(&Value::Null))?;
            Some((size, alignment))
        })
        .unwrap_or((0, 0));
    let fields = element
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut block_fields = Vec::new();
    for field in &fields {
        let field_name = field
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ShaderLayoutError::MissingField("field.name".to_string()))?;
        let field_type = field
            .get("type")
            .ok_or_else(|| ShaderLayoutError::MissingField("field.type".to_string()))?;
        let field_binding = field
            .get("binding")
            .ok_or_else(|| ShaderLayoutError::MissingField("field.binding".to_string()))?;
        match field_binding.get("kind").and_then(Value::as_str) {
            Some("uniform") => {
                let offset = field_binding
                    .get("offset")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let size = field_binding
                    .get("size")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                block_fields.push(ParameterFieldArtifact {
                    name: field_name.to_string(),
                    slang_type: type_label(field_type),
                    offset: Some(offset),
                    size: Some(size),
                    binding: None,
                    kind: None,
                });
            }
            Some("descriptorTableSlot") => {
                let slot = field_binding
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        ShaderLayoutError::MissingField("field.binding.index".to_string())
                    })? as u32;
                let (kind, count) = descriptor_info(field_type)?;
                block_fields.push(ParameterFieldArtifact {
                    name: field_name.to_string(),
                    slang_type: type_label(field_type),
                    offset: None,
                    size: None,
                    binding: Some(slot),
                    kind: Some(kind),
                });
                bindings.push(BindingArtifact {
                    group,
                    binding: slot,
                    kind,
                    stages: vec![stage],
                    count,
                    dynamic_offset: false,
                    partially_bound: false,
                    name: format!("{name}.{field_name}"),
                });
            }
            other => {
                return Err(ShaderLayoutError::UnsupportedBindingKind(format!(
                    "field '{name}.{field_name}' has binding kind '{}'",
                    other.unwrap_or("<missing>")
                )));
            }
        }
    }

    if let Some(slot) = auto_uniform_binding {
        bindings.push(BindingArtifact {
            group,
            binding: slot,
            kind: BindingKindArtifact::UniformBuffer,
            stages: vec![stage],
            count: 1,
            // FrameView (group 1) and material/draw (group 3) parameter blocks
            // are addressed through dynamic offsets in the engine contract.
            dynamic_offset: group == 1 || group == 3,
            partially_bound: false,
            name: format!("{name}.uniform"),
        });
    }

    parameter_blocks.push(ParameterBlockArtifact {
        name: name.to_string(),
        group,
        size_bytes,
        alignment,
        fields: block_fields,
    });
    Ok(())
}

fn find_descriptor_table_slot(value: &Value) -> Option<u32> {
    if value.get("kind").and_then(Value::as_str) == Some("descriptorTableSlot") {
        return value
            .get("index")
            .and_then(Value::as_u64)
            .map(|index| index as u32);
    }
    if let Some(binding) = value.get("binding")
        && let Some(slot) = find_descriptor_table_slot(binding)
    {
        return Some(slot);
    }
    if let Some(bindings) = value.get("bindings").and_then(Value::as_array) {
        for binding in bindings {
            if let Some(slot) = find_descriptor_table_slot(binding) {
                return Some(slot);
            }
        }
    }
    None
}

fn descriptor_info(value: &Value) -> Result<(BindingKindArtifact, u32), ShaderLayoutError> {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ShaderLayoutError::MissingField("type.kind".to_string()))?;
    if kind == "array" {
        let element = value
            .get("elementType")
            .ok_or_else(|| ShaderLayoutError::MissingField("array.elementType".to_string()))?;
        let (inner, inner_count) = descriptor_info(element)?;
        let element_count = value
            .get("elementCount")
            .and_then(Value::as_u64)
            .ok_or_else(|| ShaderLayoutError::MissingField("array.elementCount".to_string()))?
            as u32;
        let count = inner_count.checked_mul(element_count).ok_or_else(|| {
            ShaderLayoutError::InvalidLayout("descriptor array count overflows".to_string())
        })?;
        return Ok((inner, count));
    }
    let binding_kind = match kind {
        "samplerState" => BindingKindArtifact::Sampler,
        "constantBuffer" => BindingKindArtifact::UniformBuffer,
        "resource" => {
            let base_shape = value
                .get("baseShape")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let access = value
                .get("access")
                .and_then(Value::as_str)
                .unwrap_or("read")
                .to_ascii_lowercase();
            if base_shape.contains("texture") || base_shape.contains("image") {
                if access == "readwrite" || access == "write" {
                    BindingKindArtifact::StorageTexture
                } else {
                    BindingKindArtifact::SampledTexture
                }
            } else if base_shape.contains("structuredbuffer")
                || base_shape.contains("byteaddressbuffer")
                || base_shape.contains("rawbuffer")
                || base_shape.contains("buffer")
            {
                BindingKindArtifact::StorageBuffer
            } else if base_shape.contains("sampler") {
                BindingKindArtifact::Sampler
            } else {
                return Err(ShaderLayoutError::UnsupportedType(format!(
                    "resource baseShape '{base_shape}'"
                )));
            }
        }
        other => {
            return Err(ShaderLayoutError::UnsupportedType(format!(
                "descriptor type kind '{other}'"
            )));
        }
    };
    Ok((binding_kind, 1))
}

fn uniform_size(value: &Value) -> Option<u32> {
    let element = value.get("elementType").unwrap_or(value);
    sizes_uniform(element)
        .or_else(|| sizes_uniform(value))
        .or_else(|| {
            uniform_binding_layout(value.get("elementVarLayout").unwrap_or(&Value::Null))
                .map(|(size, _)| size)
        })
}

fn sizes_uniform(value: &Value) -> Option<u32> {
    let sizes = value.get("sizes")?.as_array()?;
    sizes.iter().find_map(|size| {
        (size.get("kind").and_then(Value::as_str) == Some("uniform"))
            .then(|| {
                size.get("value")
                    .and_then(Value::as_u64)
                    .map(|value| value as u32)
            })
            .flatten()
    })
}

fn uniform_size_and_alignment(value: &Value) -> Option<(u32, u32)> {
    let sizes = value.get("sizes")?.as_array()?;
    sizes.iter().find_map(|size| {
        if size.get("kind").and_then(Value::as_str) != Some("uniform") {
            return None;
        }
        let value = size.get("value").and_then(Value::as_u64)? as u32;
        let alignment = size.get("alignment").and_then(Value::as_u64).unwrap_or(0) as u32;
        Some((value, alignment))
    })
}

fn uniform_binding_layout(layout: &Value) -> Option<(u32, u32)> {
    let mut candidates = Vec::new();
    if let Some(binding) = layout.get("binding") {
        candidates.push(binding);
    }
    if let Some(bindings) = layout.get("bindings").and_then(Value::as_array) {
        candidates.extend(bindings.iter());
    }
    for candidate in candidates {
        if candidate.get("kind").and_then(Value::as_str) != Some("uniform") {
            continue;
        }
        let Some(size) = candidate.get("size").and_then(Value::as_u64) else {
            continue;
        };
        let alignment = candidate
            .get("alignment")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        return Some((size as u32, alignment));
    }
    None
}

fn type_label(value: &Value) -> String {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    match kind {
        "scalar" => scalar_label(
            value
                .get("scalarType")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        )
        .to_string(),
        "vector" => {
            let count = value
                .get("elementCount")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32;
            let scalar = value
                .get("elementType")
                .map(type_label)
                .unwrap_or_else(|| "unknown".to_string());
            if count == 1 {
                scalar
            } else {
                format!("{scalar}{count}")
            }
        }
        "matrix" => {
            let rows = value.get("rowCount").and_then(Value::as_u64).unwrap_or(0);
            let columns = value
                .get("columnCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let scalar = value
                .get("elementType")
                .map(type_label)
                .unwrap_or_else(|| "float".to_string());
            format!("{scalar}{rows}x{columns}")
        }
        "array" => {
            let count = value
                .get("elementCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let element = value
                .get("elementType")
                .map(type_label)
                .unwrap_or_else(|| "unknown".to_string());
            format!("{element}[{count}]")
        }
        "resource" => value
            .get("baseShape")
            .and_then(Value::as_str)
            .unwrap_or("resource")
            .to_string(),
        "samplerState" => "samplerState".to_string(),
        "constantBuffer" => format!(
            "ConstantBuffer<{}>",
            value.get("elementType").map(type_label).unwrap_or_default()
        ),
        "parameterBlock" => format!(
            "ParameterBlock<{}>",
            value.get("elementType").map(type_label).unwrap_or_default()
        ),
        "struct" => value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("struct")
            .to_string(),
        other => other.to_string(),
    }
}

fn scalar_label(scalar_type: &str) -> &str {
    match scalar_type {
        "float32" | "float" => "float",
        "float16" | "half" => "half",
        "float64" | "double" => "double",
        "int32" | "int" => "int",
        "uint32" | "uint" => "uint",
        "int64" => "int64",
        "uint64" => "uint64",
        "bool" => "bool",
        other => other,
    }
}
