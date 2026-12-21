//! Runtime schema registry for components
//!
//! Dynamic registration uses the same compiled descriptors and layout data as
//! static code generation and rejects conflicting TypeIds or layouts.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::types::{CompiledModule, ComponentType};

/// Error returned when registering a schema type.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    #[error("type id 0x{type_id:016x} collision between '{existing}' and '{incoming}'")]
    DuplicateTypeId {
        type_id: u64,
        existing: String,
        incoming: String,
    },
    #[error("duplicate schema type name '{qualified_name}'")]
    DuplicateName { qualified_name: String },
    #[error("conflicting component descriptor for '{qualified_name}'")]
    ConflictingComponent { qualified_name: String },
    #[error("invalid layout for '{qualified_name}': {reason}")]
    InvalidLayout {
        qualified_name: String,
        reason: String,
    },
}

/// Registry of component descriptors keyed by stable TypeId and qualified name.
#[derive(Debug, Default, Clone)]
pub struct SchemaRegistry {
    components: BTreeMap<u64, ComponentType>,
    by_name: BTreeMap<String, u64>,
}

impl SchemaRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one component descriptor.
    pub fn register_component(&mut self, component: ComponentType) -> Result<(), RegistryError> {
        validate_component(&component)?;
        if let Some(existing) = self.components.get(&component.type_id) {
            if existing == &component {
                return Ok(());
            }
            if existing.qualified_name == component.qualified_name {
                return Err(RegistryError::ConflictingComponent {
                    qualified_name: component.qualified_name,
                });
            }
            return Err(RegistryError::DuplicateTypeId {
                type_id: component.type_id,
                existing: existing.qualified_name.clone(),
                incoming: component.qualified_name,
            });
        }
        if let Some(existing_id) = self.by_name.get(&component.qualified_name) {
            return Err(RegistryError::DuplicateName {
                qualified_name: format!(
                    "{} (already registered with type id 0x{existing_id:016x})",
                    component.qualified_name
                ),
            });
        }
        self.by_name
            .insert(component.qualified_name.clone(), component.type_id);
        self.components.insert(component.type_id, component);
        Ok(())
    }

    /// Register all components of a compiled module.
    pub fn register_module(&mut self, module: &CompiledModule) -> Result<(), RegistryError> {
        for component in &module.components {
            self.register_component(component.clone())?;
        }
        Ok(())
    }

    /// Look up a component by stable TypeId.
    pub fn component(&self, type_id: u64) -> Option<&ComponentType> {
        self.components.get(&type_id)
    }

    /// Look up a component by qualified name.
    pub fn component_by_name(&self, qualified_name: &str) -> Option<&ComponentType> {
        let type_id = self.by_name.get(qualified_name)?;
        self.components.get(type_id)
    }

    /// Number of registered components.
    pub fn len(&self) -> usize {
        self.components.len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// Iterate registered components in TypeId order.
    pub fn iter(&self) -> impl Iterator<Item = &ComponentType> {
        self.components.values()
    }
}

/// Validate the frozen layout invariants of a component descriptor.
pub fn validate_component(component: &ComponentType) -> Result<(), RegistryError> {
    let align = component.layout.align;
    if align == 0 || !align.is_power_of_two() {
        return Err(RegistryError::InvalidLayout {
            qualified_name: component.qualified_name.clone(),
            reason: format!("align {align} is not a power of two"),
        });
    }
    if component.layout.size > 0 && !component.layout.size.is_multiple_of(align) {
        return Err(RegistryError::InvalidLayout {
            qualified_name: component.qualified_name.clone(),
            reason: format!(
                "size {} is not a multiple of align {align}",
                component.layout.size
            ),
        });
    }
    for field in &component.fields {
        let layout = &field.layout;
        if layout.align == 0 || !layout.align.is_power_of_two() {
            return Err(RegistryError::InvalidLayout {
                qualified_name: component.qualified_name.clone(),
                reason: format!(
                    "field '{}' align {} is not a power of two",
                    field.name, layout.align
                ),
            });
        }
        if layout.offset % layout.align != 0 {
            return Err(RegistryError::InvalidLayout {
                qualified_name: component.qualified_name.clone(),
                reason: format!(
                    "field '{}' offset {} is not aligned to {}",
                    field.name, layout.offset, layout.align
                ),
            });
        }
        if layout.offset as u64 + layout.size as u64 > component.layout.size as u64 {
            return Err(RegistryError::InvalidLayout {
                qualified_name: component.qualified_name.clone(),
                reason: format!("field '{}' exceeds component size", field.name),
            });
        }
    }
    Ok(())
}
