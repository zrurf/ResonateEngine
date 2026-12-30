use std::collections::BTreeSet;

use crate::shader::{BindingKindArtifact, ParameterBlockArtifact};

use super::{
    MaterialDefinition, MaterialError, MaterialParameter, MaterialParameterType, MaterialSampler,
    MaterialValue,
};

/// Resolved resource for one material descriptor binding: either a named
/// resource reference (texture/etc.) or a complete per-material sampler state.
#[derive(Debug, Clone, PartialEq)]
pub enum MaterialResourceValue {
    Resource(String),
    Sampler(MaterialSampler),
}

/// One material resource parameter resolved to a parameter-block binding.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialResourceBinding {
    pub name: String,
    pub binding: u32,
    pub kind: BindingKindArtifact,
    pub resource: MaterialResourceValue,
}

/// Packed CPU parameter bytes and resolved resource bindings for one material
/// `ParameterBlock`.
#[derive(Debug, Clone, PartialEq)]
pub struct PackedMaterialParameters {
    pub data: Vec<u8>,
    pub resources: Vec<MaterialResourceBinding>,
}

/// Pack a material definition into the reflected CPU parameter layout of one
/// `ParameterBlock` (for example the Group 3 material block).
pub fn pack_material_parameters(
    block: &ParameterBlockArtifact,
    definition: &MaterialDefinition,
) -> Result<PackedMaterialParameters, MaterialError> {
    definition
        .validate()
        .map_err(|error| MaterialError::Packing {
            code: "material.invalid-definition".to_string(),
            message: error.to_string(),
        })?;
    let mut data = vec![0u8; block.size_bytes as usize];
    let mut resources = Vec::new();
    let mut used_parameters = BTreeSet::new();

    for field in &block.fields {
        let default_parameter;
        let parameter = match definition.parameters.get(&field.name) {
            Some(parameter) => {
                used_parameters.insert(field.name.clone());
                parameter
            }
            None => match optional_parameter_default(&field.name) {
                Some(parameter) => {
                    default_parameter = parameter;
                    &default_parameter
                }
                None => {
                    return Err(MaterialError::Packing {
                        code: "material.parameter-missing".to_string(),
                        message: format!(
                            "parameter block '{}' requires material parameter '{}'",
                            block.name, field.name
                        ),
                    });
                }
            },
        };
        if let Some(offset) = field.offset {
            if !data_field_type_matches(parameter.kind, &field.slang_type) {
                return Err(MaterialError::Packing {
                    code: "material.parameter-type".to_string(),
                    message: format!(
                        "material parameter '{}' type '{}' does not match shader field type '{}'",
                        field.name,
                        parameter.kind.as_str(),
                        field.slang_type
                    ),
                });
            }
            let expected = data_size(parameter)?;
            let capacity = field.size.unwrap_or(expected as u32) as usize;
            if expected > capacity {
                return Err(MaterialError::Packing {
                    code: "material.parameter-size".to_string(),
                    message: format!(
                        "material parameter '{}' needs {expected} bytes but shader field reserves {capacity}",
                        field.name
                    ),
                });
            }
            let end = offset as usize + expected;
            if end > data.len() {
                return Err(MaterialError::Packing {
                    code: "material.parameter-bounds".to_string(),
                    message: format!(
                        "material parameter '{}' at offset {offset} exceeds block size {}",
                        field.name, block.size_bytes
                    ),
                });
            }
            write_parameter(&mut data[offset as usize..end], parameter);
        } else if let Some(binding) = field.binding {
            let kind = field.kind.ok_or_else(|| MaterialError::Packing {
                code: "material.invalid-block".to_string(),
                message: format!(
                    "shader parameter field '{}' has a binding without a descriptor kind",
                    field.name
                ),
            })?;
            if !resource_type_matches(parameter.kind, kind) {
                return Err(MaterialError::Packing {
                    code: "material.parameter-type".to_string(),
                    message: format!(
                        "material parameter '{}' type '{}' does not match descriptor kind {:?}",
                        field.name,
                        parameter.kind.as_str(),
                        kind
                    ),
                });
            }
            let resource = match &parameter.value {
                MaterialValue::Resource(resource)
                    if parameter.kind == MaterialParameterType::Texture =>
                {
                    MaterialResourceValue::Resource(resource.clone())
                }
                MaterialValue::Sampler(sampler)
                    if parameter.kind == MaterialParameterType::Sampler =>
                {
                    MaterialResourceValue::Sampler(sampler.clone())
                }
                _ => {
                    return Err(MaterialError::Packing {
                        code: "material.parameter-type".to_string(),
                        message: format!(
                            "material resource parameter '{}' does not match declared type '{}'",
                            field.name,
                            parameter.kind.as_str()
                        ),
                    });
                }
            };
            resources.push(MaterialResourceBinding {
                name: field.name.clone(),
                binding,
                kind,
                resource,
            });
        } else {
            return Err(MaterialError::Packing {
                code: "material.invalid-block".to_string(),
                message: format!(
                    "shader parameter field '{}' has neither uniform offset nor descriptor binding",
                    field.name
                ),
            });
        }
    }

    for parameter_name in definition.parameters.keys() {
        if !used_parameters.contains(parameter_name) {
            return Err(MaterialError::Packing {
                code: "material.parameter-unknown".to_string(),
                message: format!(
                    "material parameter '{parameter_name}' is not present in parameter block '{}'",
                    block.name
                ),
            });
        }
    }
    resources.sort_by_key(|binding| binding.binding);
    Ok(PackedMaterialParameters { data, resources })
}

/// Neutral defaults for optional surface PBR parameters so older material
/// definitions keep loading after texture channels are added.
fn optional_parameter_default(name: &str) -> Option<MaterialParameter> {
    let (kind, value) = match name {
        "normalScale" | "emissiveStrength" => {
            (MaterialParameterType::Scalar, MaterialValue::Scalar(1.0))
        }
        "emissiveColor" => (
            MaterialParameterType::Color,
            MaterialValue::Color([0.0, 0.0, 0.0, 1.0]),
        ),
        "normalEnabled" | "emissiveEnabled" => (MaterialParameterType::Int, MaterialValue::Int(0)),
        "metallicChannel" | "roughnessChannel" | "occlusionChannel" => {
            (MaterialParameterType::Int, MaterialValue::Int(-1))
        }
        "albedo" | "metallicMap" | "roughnessMap" | "occlusionMap" => (
            MaterialParameterType::Texture,
            MaterialValue::Resource("default:white".to_string()),
        ),
        "normalMap" => (
            MaterialParameterType::Texture,
            MaterialValue::Resource("default:normal".to_string()),
        ),
        "emissiveMap" => (
            MaterialParameterType::Texture,
            MaterialValue::Resource("default:black".to_string()),
        ),
        "albedoSampler" | "normalSampler" | "metallicSampler" | "roughnessSampler"
        | "occlusionSampler" | "emissiveSampler" => (
            MaterialParameterType::Sampler,
            MaterialValue::Sampler(MaterialSampler::default()),
        ),
        _ => return None,
    };
    Some(MaterialParameter { kind, value })
}

fn data_field_type_matches(kind: MaterialParameterType, slang_type: &str) -> bool {
    match kind {
        MaterialParameterType::Scalar => slang_type == "float",
        MaterialParameterType::Bool => slang_type == "bool",
        MaterialParameterType::Int => slang_type == "int",
        MaterialParameterType::Float2 => slang_type == "float2",
        MaterialParameterType::Float3 => slang_type == "float3",
        MaterialParameterType::Float4 | MaterialParameterType::Color => slang_type == "float4",
        MaterialParameterType::Texture | MaterialParameterType::Sampler => false,
    }
}

fn resource_type_matches(kind: MaterialParameterType, binding: BindingKindArtifact) -> bool {
    match kind {
        MaterialParameterType::Texture => matches!(
            binding,
            BindingKindArtifact::SampledTexture | BindingKindArtifact::StorageTexture
        ),
        MaterialParameterType::Sampler => binding == BindingKindArtifact::Sampler,
        _ => false,
    }
}

fn data_size(parameter: &MaterialParameter) -> Result<usize, MaterialError> {
    match parameter.value {
        MaterialValue::Scalar(_) | MaterialValue::Int(_) => Ok(4),
        MaterialValue::Bool(_) => Ok(4),
        MaterialValue::Float2(_) => Ok(8),
        MaterialValue::Float3(_) => Ok(12),
        MaterialValue::Float4(_) | MaterialValue::Color(_) => Ok(16),
        MaterialValue::Resource(_) | MaterialValue::Sampler(_) => Err(MaterialError::Packing {
            code: "material.parameter-type".to_string(),
            message: "resource parameter cannot be packed as uniform data".to_string(),
        }),
    }
}

fn write_parameter(destination: &mut [u8], parameter: &MaterialParameter) {
    match &parameter.value {
        MaterialValue::Scalar(value) => destination[..4].copy_from_slice(&value.to_le_bytes()),
        MaterialValue::Bool(value) => {
            destination[..4].copy_from_slice(&u32::from(*value).to_le_bytes())
        }
        MaterialValue::Int(value) => destination[..4].copy_from_slice(&value.to_le_bytes()),
        MaterialValue::Float2(values) => write_f32s(destination, values),
        MaterialValue::Float3(values) => write_f32s(destination, values),
        MaterialValue::Float4(values) | MaterialValue::Color(values) => {
            write_f32s(destination, values)
        }
        MaterialValue::Resource(_) | MaterialValue::Sampler(_) => {
            debug_assert!(false, "resource parameter cannot be packed")
        }
    }
}

fn write_f32s(destination: &mut [u8], values: &[f32]) {
    for (index, value) in values.iter().enumerate() {
        let offset = index * 4;
        destination[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}
