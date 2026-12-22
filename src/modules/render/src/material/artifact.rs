use std::fs;
use std::path::Path;
use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetKindDescriptor, AssetKindRegistry,
    CookedPayloadDecoder, DecodedPayload, decode_rasset, encode_rasset,
};
use serde::{Deserialize, Serialize};

use crate::binary::{Reader, Writer};

use super::{
    COOKED_MATERIAL_FORMAT_VERSION, COOKED_MATERIAL_KIND, MaterialAddressMode, MaterialBlendMode,
    MaterialBorderColor, MaterialCompareOp, MaterialCullMode, MaterialDefinition, MaterialError,
    MaterialFilterMode, MaterialParameter, MaterialParameterType, MaterialRenderState,
    MaterialSampler, MaterialShaderRef, MaterialValue,
};

/// Payload decoder for the `resonate.material` kind.
#[derive(Debug, Clone, Copy, Default)]
pub struct MaterialPayloadDecoder;

impl CookedPayloadDecoder for MaterialPayloadDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        CookedMaterial::from_payload(payload)
            .map(|material| Box::new(material) as DecodedPayload)
            .map_err(|error| AssetError::InvalidCookedPayload {
                format_id: COOKED_MATERIAL_KIND.to_string(),
                message: error.to_string(),
            })
    }
}

/// Semantic kind descriptor for `resonate.material`.
pub fn material_kind_descriptor() -> AssetKindDescriptor {
    AssetKindDescriptor::new(COOKED_MATERIAL_KIND, COOKED_MATERIAL_FORMAT_VERSION)
        .with_format(COOKED_MATERIAL_KIND)
}

/// Register the `resonate.material` semantic kind.
pub fn register_material_kind(registry: &mut AssetKindRegistry) -> Result<(), AssetError> {
    registry.register_builtin(material_kind_descriptor())
}

/// Payload format descriptor for `resonate.material`.
pub fn material_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        COOKED_MATERIAL_KIND,
        COOKED_MATERIAL_FORMAT_VERSION,
        Arc::new(MaterialPayloadDecoder),
    )
    .with_extension("rasset")
    .with_canonical_extension("rasset")
}

/// Register the `resonate.material` payload format.
pub fn register_material_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(material_format_descriptor())
}

/// Versioned, checksummed cooked material artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CookedMaterial {
    pub format_version: u32,
    pub definition: MaterialDefinition,
    pub source_hash: [u8; 32],
}

fn encode_parameter_value(writer: &mut Writer, value: &MaterialValue) {
    match value {
        MaterialValue::Scalar(value) => writer.f32(*value),
        MaterialValue::Bool(value) => writer.bool(*value),
        MaterialValue::Int(value) => writer.i32(*value),
        MaterialValue::Float2(values) => {
            writer.f32(values[0]);
            writer.f32(values[1]);
        }
        MaterialValue::Float3(values) => {
            writer.f32(values[0]);
            writer.f32(values[1]);
            writer.f32(values[2]);
        }
        MaterialValue::Float4(values) | MaterialValue::Color(values) => {
            for value in values {
                writer.f32(*value);
            }
        }
        MaterialValue::Resource(value) => writer.string(value),
        MaterialValue::Sampler(sampler) => encode_sampler(writer, sampler),
    }
}

fn encode_sampler(writer: &mut Writer, sampler: &MaterialSampler) {
    writer.u8(sampler.mag_filter.code());
    writer.u8(sampler.min_filter.code());
    writer.u8(sampler.mipmap_filter.code());
    writer.u8(sampler.address_u.code());
    writer.u8(sampler.address_v.code());
    writer.u8(sampler.address_w.code());
    match sampler.compare {
        Some(compare) => {
            writer.bool(true);
            writer.u8(compare.code());
        }
        None => writer.bool(false),
    }
    writer.u8(sampler.border_color.code());
    writer.u8(sampler.max_anisotropy);
    writer.f32(sampler.lod_min_clamp);
    writer.f32(sampler.lod_max_clamp);
}

fn decode_sampler(reader: &mut Reader<'_>) -> Result<MaterialSampler, MaterialError> {
    let mag_filter = MaterialFilterMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler mag_filter code".to_string()))?;
    let min_filter = MaterialFilterMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler min_filter code".to_string()))?;
    let mipmap_filter = MaterialFilterMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler mipmap_filter code".to_string()))?;
    let address_u = MaterialAddressMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler address_u code".to_string()))?;
    let address_v = MaterialAddressMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler address_v code".to_string()))?;
    let address_w = MaterialAddressMode::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler address_w code".to_string()))?;
    let compare = if reader.bool().map_err(decode_error)? {
        Some(
            MaterialCompareOp::from_code(reader.u8().map_err(decode_error)?)
                .ok_or_else(|| decode_error("unknown material sampler compare code".to_string()))?,
        )
    } else {
        None
    };
    let border_color = MaterialBorderColor::from_code(reader.u8().map_err(decode_error)?)
        .ok_or_else(|| decode_error("unknown material sampler border_color code".to_string()))?;
    let max_anisotropy = reader.u8().map_err(decode_error)?;
    let lod_min_clamp = reader.f32().map_err(decode_error)?;
    let lod_max_clamp = reader.f32().map_err(decode_error)?;
    let sampler = MaterialSampler {
        mag_filter,
        min_filter,
        mipmap_filter,
        address_u,
        address_v,
        address_w,
        compare,
        border_color,
        max_anisotropy,
        lod_min_clamp,
        lod_max_clamp,
    };
    sampler.validate()?;
    Ok(sampler)
}

fn decode_parameter_value(
    reader: &mut Reader<'_>,
    kind: MaterialParameterType,
) -> Result<MaterialValue, MaterialError> {
    Ok(match kind {
        MaterialParameterType::Scalar => MaterialValue::Scalar(reader.f32().map_err(decode_error)?),
        MaterialParameterType::Bool => MaterialValue::Bool(reader.bool().map_err(decode_error)?),
        MaterialParameterType::Int => MaterialValue::Int(reader.i32().map_err(decode_error)?),
        MaterialParameterType::Float2 => MaterialValue::Float2([
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
        ]),
        MaterialParameterType::Float3 => MaterialValue::Float3([
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
        ]),
        MaterialParameterType::Float4 => MaterialValue::Float4([
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
        ]),
        MaterialParameterType::Color => MaterialValue::Color([
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
            reader.f32().map_err(decode_error)?,
        ]),
        MaterialParameterType::Texture => {
            MaterialValue::Resource(reader.string().map_err(decode_error)?)
        }
        MaterialParameterType::Sampler => MaterialValue::Sampler(decode_sampler(reader)?),
    })
}

fn decode_error(message: String) -> MaterialError {
    MaterialError::Artifact(format!("decode: {message}"))
}

fn asset_error(error: AssetError) -> MaterialError {
    MaterialError::Artifact(error.to_string())
}

impl CookedMaterial {
    pub fn new(definition: MaterialDefinition, source: &[u8]) -> Result<Self, MaterialError> {
        definition.validate()?;
        Ok(Self {
            format_version: COOKED_MATERIAL_FORMAT_VERSION,
            definition,
            source_hash: *blake3::hash(source).as_bytes(),
        })
    }

    pub fn validate(&self) -> Result<(), MaterialError> {
        if self.format_version != COOKED_MATERIAL_FORMAT_VERSION {
            return Err(MaterialError::Artifact(format!(
                "unsupported cooked material format version {}",
                self.format_version
            )));
        }
        self.definition.validate()?;
        Ok(())
    }

    /// Encode only the kind-owned payload; the shared `.rasset` shell is added
    /// by [`Self::to_bytes`] or the Builder cook pipeline.
    pub fn to_payload(&self) -> Result<Vec<u8>, MaterialError> {
        self.validate()?;
        let mut writer = Writer::new();
        let definition = &self.definition;
        writer.string(&definition.name);
        writer.u32(definition.version);
        writer.string(&definition.shader.model);
        match &definition.shader.module {
            Some(module) => {
                writer.bool(true);
                writer.string(module);
            }
            None => writer.bool(false),
        }
        writer.u32(definition.static_features.len() as u32);
        for (name, value) in &definition.static_features {
            writer.string(name);
            writer.string(value);
        }
        writer.u32(definition.parameters.len() as u32);
        for (name, parameter) in &definition.parameters {
            writer.string(name);
            writer.u8(parameter.kind.code());
            encode_parameter_value(&mut writer, &parameter.value);
        }
        writer.u8(definition.render_state.blend.code());
        writer.u8(definition.render_state.cull.code());
        writer.bool(definition.render_state.depth_test);
        writer.bool(definition.render_state.depth_write);
        writer.bytes(&self.source_hash);
        Ok(writer.finish())
    }

    /// Encode a cooked material into the shared `.rasset` container.
    pub fn to_bytes(&self) -> Result<Vec<u8>, MaterialError> {
        let payload = self.to_payload()?;
        encode_rasset(
            COOKED_MATERIAL_KIND,
            COOKED_MATERIAL_FORMAT_VERSION,
            &payload,
        )
        .map_err(asset_error)
    }

    /// Decode a `resonate.material` payload without an outer container.
    pub fn from_payload(payload: &[u8]) -> Result<Self, MaterialError> {
        let mut reader = Reader::new(payload);
        let name = reader.string().map_err(decode_error)?;
        let version = reader.u32().map_err(decode_error)?;
        let shader_model = reader.string().map_err(decode_error)?;
        let shader_module = if reader.bool().map_err(decode_error)? {
            Some(reader.string().map_err(decode_error)?)
        } else {
            None
        };
        let static_count = reader.count().map_err(decode_error)?;
        let mut static_features = std::collections::BTreeMap::new();
        for _ in 0..static_count {
            let key = reader.string().map_err(decode_error)?;
            let value = reader.string().map_err(decode_error)?;
            if static_features.insert(key.clone(), value).is_some() {
                return Err(decode_error(format!(
                    "duplicate material static feature '{key}'"
                )));
            }
        }
        let parameter_count = reader.count().map_err(decode_error)?;
        let mut parameters = std::collections::BTreeMap::new();
        for _ in 0..parameter_count {
            let parameter_name = reader.string().map_err(decode_error)?;
            let kind = MaterialParameterType::from_code(reader.u8().map_err(decode_error)?)
                .ok_or_else(|| {
                    decode_error(format!(
                        "unknown material parameter type code for '{parameter_name}'"
                    ))
                })?;
            let value = decode_parameter_value(&mut reader, kind)?;
            if parameters
                .insert(parameter_name.clone(), MaterialParameter { kind, value })
                .is_some()
            {
                return Err(decode_error(format!(
                    "duplicate material parameter '{parameter_name}'"
                )));
            }
        }
        let blend = MaterialBlendMode::from_code(reader.u8().map_err(decode_error)?)
            .ok_or_else(|| decode_error("unknown material blend mode code".to_string()))?;
        let cull = MaterialCullMode::from_code(reader.u8().map_err(decode_error)?)
            .ok_or_else(|| decode_error("unknown material cull mode code".to_string()))?;
        let render_state = MaterialRenderState {
            blend,
            cull,
            depth_test: reader.bool().map_err(decode_error)?,
            depth_write: reader.bool().map_err(decode_error)?,
        };
        let mut source_hash = [0u8; 32];
        source_hash.copy_from_slice(reader.bytes(32).map_err(decode_error)?);
        reader.finish().map_err(decode_error)?;
        let material = Self {
            format_version: COOKED_MATERIAL_FORMAT_VERSION,
            definition: MaterialDefinition {
                name,
                version,
                shader: MaterialShaderRef {
                    model: shader_model,
                    module: shader_module,
                },
                static_features,
                parameters,
                render_state,
            },
            source_hash,
        };
        material.validate()?;
        Ok(material)
    }

    /// Decode a `.rasset` file carrying the `resonate.material` payload format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MaterialError> {
        let view = decode_rasset(bytes).map_err(asset_error)?;
        if view.format_id != COOKED_MATERIAL_KIND {
            return Err(MaterialError::Artifact(format!(
                "expected asset format '{COOKED_MATERIAL_KIND}', found '{}'",
                view.format_id
            )));
        }
        if view.format_version != COOKED_MATERIAL_FORMAT_VERSION {
            return Err(MaterialError::Artifact(format!(
                "unsupported material format version {} (expected {COOKED_MATERIAL_FORMAT_VERSION})",
                view.format_version
            )));
        }
        Self::from_payload(view.payload)
    }

    pub fn content_hash(&self) -> Result<String, MaterialError> {
        Ok(blake3::hash(&self.to_bytes()?).to_hex().to_string())
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), MaterialError> {
        let bytes = self.to_bytes()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| MaterialError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        }
        fs::write(path, bytes).map_err(|error| MaterialError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }

    pub fn read_from_path(path: &Path) -> Result<Self, MaterialError> {
        let bytes = fs::read(path).map_err(|error| MaterialError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::from_bytes(&bytes)
    }
}
