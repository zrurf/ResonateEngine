//! Schema compiler, layout engine, lockfiles, codegen, and runtime registry
//!
//! `.rschema` sources are parsed as a strict XML subset, validated, laid out
//! with one deterministic algorithm, locked with `schemas.lock.json`, and
//! lowered to Rust/C# source plus editor metadata.

pub mod codegen;
pub mod compile;
pub mod diagnostic;
pub mod handles;
pub mod lockfile;
mod parse;
pub mod registry;
mod shape;
pub mod types;
pub mod xml;

pub use compile::{SourceFile, compile};
pub use diagnostic::{Diagnostic, DiagnosticBag, Severity};
pub use handles::{AssetHandle, BlobHandle, EntityHandle, Optional, StringHandle};
pub use registry::{RegistryError, SchemaRegistry};
pub use types::{
    BitmaskType, BitmaskValue, BuiltinType, CompiledField, CompiledModule, CompiledSchema,
    ComponentType, EnumType, EnumValue, FieldConstraints, FieldLayout, FieldType, ImportDecl,
    Migration, NodeField, NodeOverride, NodeType, NodeUse, StructType, TypeLayout, stable_type_id,
};
