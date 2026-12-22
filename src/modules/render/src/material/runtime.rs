use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::BuildHasherDefault;

use hashbrown::HashMap as HashBrownMap;

use crate::shader::{ParameterBlockArtifact, ShaderLayoutArtifact};

use super::{
    CookedMaterial, MaterialDefinition, MaterialError, MaterialParameterType, MaterialValue,
    PackedMaterialParameters, pack_material_parameters,
};

/// Runtime material instance: a material definition plus validated parameter
/// overrides. Overrides only change data values, never parameter types or
/// static features.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialInstance {
    definition: MaterialDefinition,
    overrides: BTreeMap<String, MaterialValue>,
}

impl MaterialInstance {
    pub fn new(definition: MaterialDefinition) -> Result<Self, MaterialError> {
        definition.validate()?;
        Ok(Self {
            definition,
            overrides: BTreeMap::new(),
        })
    }

    pub fn from_cooked(cooked: &CookedMaterial) -> Result<Self, MaterialError> {
        cooked.validate()?;
        Self::new(cooked.definition.clone())
    }

    pub fn definition(&self) -> &MaterialDefinition {
        &self.definition
    }

    pub fn overrides(&self) -> &BTreeMap<String, MaterialValue> {
        &self.overrides
    }

    pub fn set_override(
        &mut self,
        name: impl Into<String>,
        value: MaterialValue,
    ) -> Result<(), MaterialError> {
        let name = name.into();
        let parameter =
            self.definition
                .parameters
                .get(&name)
                .ok_or_else(|| MaterialError::Instance {
                    code: "material.override-unknown".to_string(),
                    message: format!(
                        "material '{}' has no parameter named '{name}'",
                        self.definition.name
                    ),
                })?;
        validate_override_value(&name, parameter.kind, &value)?;
        self.overrides.insert(name, value);
        Ok(())
    }

    pub fn remove_override(&mut self, name: &str) -> bool {
        self.overrides.remove(name).is_some()
    }

    pub fn clear_overrides(&mut self) {
        self.overrides.clear();
    }

    pub fn parameter(&self, name: &str) -> Option<&MaterialValue> {
        if let Some(value) = self.overrides.get(name) {
            return Some(value);
        }
        self.definition
            .parameters
            .get(name)
            .map(|parameter| &parameter.value)
    }

    pub fn resolved_definition(&self) -> MaterialDefinition {
        let mut definition = self.definition.clone();
        for (name, value) in &self.overrides {
            if let Some(parameter) = definition.parameters.get_mut(name) {
                parameter.value = value.clone();
            }
        }
        definition
    }

    pub fn pack(
        &self,
        block: &ParameterBlockArtifact,
    ) -> Result<PackedMaterialParameters, MaterialError> {
        pack_material_parameters(block, &self.resolved_definition())
    }

    /// Stable hash of the resolved material definition (defaults and
    /// overrides) for parameter-pack and GPU-slot deduplication.
    pub fn content_hash(&self) -> Result<String, MaterialError> {
        let bytes = serde_json::to_vec(&self.resolved_definition())
            .map_err(|error| MaterialError::Artifact(error.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

fn validate_override_value(
    name: &str,
    kind: MaterialParameterType,
    value: &MaterialValue,
) -> Result<(), MaterialError> {
    let matches_type = match (kind, value) {
        (MaterialParameterType::Scalar, MaterialValue::Scalar(_))
        | (MaterialParameterType::Bool, MaterialValue::Bool(_))
        | (MaterialParameterType::Int, MaterialValue::Int(_))
        | (MaterialParameterType::Float2, MaterialValue::Float2(_))
        | (MaterialParameterType::Float3, MaterialValue::Float3(_))
        | (MaterialParameterType::Float4, MaterialValue::Float4(_))
        | (MaterialParameterType::Color, MaterialValue::Color(_)) => true,
        (MaterialParameterType::Texture, MaterialValue::Resource(resource)) => !resource.is_empty(),
        (MaterialParameterType::Sampler, MaterialValue::Sampler(sampler)) => {
            if let Some(message) = sampler.validation_message() {
                return Err(MaterialError::Instance {
                    code: "material.override-invalid".to_string(),
                    message: format!(
                        "override for parameter '{name}' has an invalid sampler: {message}"
                    ),
                });
            }
            true
        }
        _ => false,
    };
    if !matches_type {
        return Err(MaterialError::Instance {
            code: "material.override-type".to_string(),
            message: format!(
                "override for parameter '{name}' does not match declared type '{}'",
                kind.as_str()
            ),
        });
    }
    let finite = match value {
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
        return Err(MaterialError::Instance {
            code: "material.override-invalid".to_string(),
            message: format!("override for parameter '{name}' contains a non-finite float"),
        });
    }
    Ok(())
}

/// Locate and validate the material `ParameterBlock` (Group 3) for a shader
/// layout, checking that the material definition matches every reflected
/// field and that no extra parameters are declared.
pub fn validate_material_contract<'a>(
    definition: &MaterialDefinition,
    layout: &'a ShaderLayoutArtifact,
) -> Result<&'a ParameterBlockArtifact, MaterialError> {
    definition.validate()?;
    layout.validate().map_err(|error| MaterialError::Contract {
        code: "material.invalid-layout".to_string(),
        message: error.to_string(),
    })?;
    let block = find_material_parameter_block(layout).ok_or_else(|| MaterialError::Contract {
        code: "material.contract-missing-block".to_string(),
        message: format!(
            "shader layout has no material ParameterBlock in Group 3 for material '{}'",
            definition.name
        ),
    })?;
    pack_material_parameters(block, definition).map_err(|error| match error {
        MaterialError::Packing { code, message } => MaterialError::Contract { code, message },
        other => other,
    })?;
    Ok(block)
}

/// Find the Group 3 material parameter block by convention name, falling back
/// to the only Group 3 block when unambiguous.
pub fn find_material_parameter_block(
    layout: &ShaderLayoutArtifact,
) -> Option<&ParameterBlockArtifact> {
    if let Some(block) = layout
        .parameter_blocks
        .iter()
        .find(|block| block.group == 3 && block.name == "materialParams")
    {
        return Some(block);
    }
    let mut candidates = layout
        .parameter_blocks
        .iter()
        .filter(|block| block.group == 3);
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

/// Cache for packed material parameter bytes keyed by resolved material
/// content hash and reflected parameter-block layout hash.
#[derive(Debug, Default)]
pub struct MaterialPackCache {
    entries:
        HashBrownMap<(String, String), PackedMaterialParameters, BuildHasherDefault<DefaultHasher>>,
}

impl MaterialPackCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn pack(
        &mut self,
        instance: &MaterialInstance,
        block: &ParameterBlockArtifact,
    ) -> Result<&PackedMaterialParameters, MaterialError> {
        let instance_hash = instance.content_hash()?;
        let layout_bytes = serde_json::to_vec(block)
            .map_err(|error| MaterialError::Artifact(error.to_string()))?;
        let layout_hash = blake3::hash(&layout_bytes).to_hex().to_string();
        let key = (instance_hash, layout_hash);
        if !self.entries.contains_key(&key) {
            let packed = instance.pack(block)?;
            self.entries.insert(key.clone(), packed);
        }
        Ok(self
            .entries
            .get(&key)
            .expect("packed material entry was inserted above"))
    }
}
