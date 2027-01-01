//! Runtime schema registry for components
//!
//! Dynamic registration uses the same compiled descriptors and layout data as
//! static code generation and rejects conflicting TypeIds or layouts.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::types::{BitmaskType, CompiledModule, ComponentType, EnumType, StructType};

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

/// Registry of components, enums, bitmasks and structs keyed by stable TypeId
/// and qualified name.
#[derive(Debug, Default, Clone)]
pub struct SchemaRegistry {
    components: BTreeMap<u64, ComponentType>,
    by_name: BTreeMap<String, u64>,
    enums: BTreeMap<u64, EnumType>,
    enum_by_name: BTreeMap<String, u64>,
    bitmasks: BTreeMap<u64, BitmaskType>,
    bitmask_by_name: BTreeMap<String, u64>,
    structs: BTreeMap<u64, StructType>,
    struct_by_name: BTreeMap<String, u64>,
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

    /// Register all enums, bitmasks, structs and components of a compiled module.
    pub fn register_module(&mut self, module: &CompiledModule) -> Result<(), RegistryError> {
        for enum_type in &module.enums {
            self.register_enum(enum_type.clone())?;
        }
        for bitmask in &module.bitmasks {
            self.register_bitmask(bitmask.clone())?;
        }
        for struct_type in &module.structs {
            self.register_struct(struct_type.clone())?;
        }
        for component in &module.components {
            self.register_component(component.clone())?;
        }
        Ok(())
    }

    /// Register one enum descriptor.
    pub fn register_enum(&mut self, value: EnumType) -> Result<(), RegistryError> {
        if let Some(existing) = self.enums.get(&value.type_id) {
            if existing == &value {
                return Ok(());
            }
            if existing.qualified_name == value.qualified_name {
                return Err(RegistryError::DuplicateName {
                    qualified_name: format!("{} (enum)", value.qualified_name),
                });
            }
            return Err(RegistryError::DuplicateTypeId {
                type_id: value.type_id,
                existing: existing.qualified_name.clone(),
                incoming: value.qualified_name,
            });
        }
        self.enum_by_name
            .insert(value.qualified_name.clone(), value.type_id);
        self.enums.insert(value.type_id, value);
        Ok(())
    }

    /// Register one bitmask descriptor.
    pub fn register_bitmask(&mut self, value: BitmaskType) -> Result<(), RegistryError> {
        if let Some(existing) = self.bitmasks.get(&value.type_id) {
            if existing == &value {
                return Ok(());
            }
            if existing.qualified_name == value.qualified_name {
                return Err(RegistryError::DuplicateName {
                    qualified_name: format!("{} (bitmask)", value.qualified_name),
                });
            }
            return Err(RegistryError::DuplicateTypeId {
                type_id: value.type_id,
                existing: existing.qualified_name.clone(),
                incoming: value.qualified_name,
            });
        }
        self.bitmask_by_name
            .insert(value.qualified_name.clone(), value.type_id);
        self.bitmasks.insert(value.type_id, value);
        Ok(())
    }

    /// Register one struct descriptor.
    pub fn register_struct(&mut self, value: StructType) -> Result<(), RegistryError> {
        if let Some(existing) = self.structs.get(&value.type_id) {
            if existing == &value {
                return Ok(());
            }
            if existing.qualified_name == value.qualified_name {
                return Err(RegistryError::DuplicateName {
                    qualified_name: format!("{} (struct)", value.qualified_name),
                });
            }
            return Err(RegistryError::DuplicateTypeId {
                type_id: value.type_id,
                existing: existing.qualified_name.clone(),
                incoming: value.qualified_name,
            });
        }
        self.struct_by_name
            .insert(value.qualified_name.clone(), value.type_id);
        self.structs.insert(value.type_id, value);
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

    /// Look up an enum by qualified name.
    pub fn enum_by_name(&self, qualified_name: &str) -> Option<&EnumType> {
        let type_id = self.enum_by_name.get(qualified_name)?;
        self.enums.get(type_id)
    }

    /// Look up a bitmask by qualified name.
    pub fn bitmask_by_name(&self, qualified_name: &str) -> Option<&BitmaskType> {
        let type_id = self.bitmask_by_name.get(qualified_name)?;
        self.bitmasks.get(type_id)
    }

    /// Look up a struct by qualified name.
    pub fn struct_by_name(&self, qualified_name: &str) -> Option<&StructType> {
        let type_id = self.struct_by_name.get(qualified_name)?;
        self.structs.get(type_id)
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
