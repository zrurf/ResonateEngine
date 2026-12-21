//! Compiled schema descriptors

use std::collections::BTreeMap;

use crate::diagnostic::{Diagnostic, Severity};

/// Stable 64-bit type ID from the first 8 bytes (little-endian) of the
/// BLAKE3-256 digest of the UTF-8 qualified name.
pub fn stable_type_id(qualified_name: &str) -> u64 {
    let hash = blake3::hash(qualified_name.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&hash.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

/// Primitive and builtin field types.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BuiltinType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Vec2,
    Vec3,
    Vec4,
    Quat,
    Mat4,
    Entity,
    Asset(String),
    String,
    Blob,
}

impl BuiltinType {
    /// Parse a builtin keyword (not including `asset:` forms).
    pub fn from_keyword(name: &str) -> Option<Self> {
        Some(match name {
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "f32" => Self::F32,
            "f64" => Self::F64,
            "bool" => Self::Bool,
            "vec2" => Self::Vec2,
            "vec3" => Self::Vec3,
            "vec4" => Self::Vec4,
            "quat" => Self::Quat,
            "mat4" => Self::Mat4,
            "entity" => Self::Entity,
            "string" => Self::String,
            "blob" => Self::Blob,
            _ => return None,
        })
    }

    /// Canonical type text.
    pub fn canonical(&self) -> String {
        match self {
            Self::I8 => "i8".into(),
            Self::I16 => "i16".into(),
            Self::I32 => "i32".into(),
            Self::I64 => "i64".into(),
            Self::U8 => "u8".into(),
            Self::U16 => "u16".into(),
            Self::U32 => "u32".into(),
            Self::U64 => "u64".into(),
            Self::F32 => "f32".into(),
            Self::F64 => "f64".into(),
            Self::Bool => "bool".into(),
            Self::Vec2 => "vec2".into(),
            Self::Vec3 => "vec3".into(),
            Self::Vec4 => "vec4".into(),
            Self::Quat => "quat".into(),
            Self::Mat4 => "mat4".into(),
            Self::Entity => "entity".into(),
            Self::Asset(kind) => format!("asset:{kind}"),
            Self::String => "string".into(),
            Self::Blob => "blob".into(),
        }
    }

    /// Size and natural alignment in bytes.
    pub fn size_align(&self) -> (u32, u32) {
        match self {
            Self::I8 | Self::U8 | Self::Bool => (1, 1),
            Self::I16 | Self::U16 => (2, 2),
            Self::I32 | Self::U32 | Self::F32 => (4, 4),
            Self::I64 | Self::U64 | Self::F64 => (8, 8),
            Self::Vec2 => (8, 4),
            Self::Vec3 => (12, 4),
            Self::Vec4 | Self::Quat => (16, 4),
            Self::Mat4 => (64, 4),
            Self::Entity | Self::Asset(_) | Self::String | Self::Blob => (8, 4),
        }
    }

    /// Whether this is a signed or unsigned integer scalar.
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Self::I8
                | Self::I16
                | Self::I32
                | Self::I64
                | Self::U8
                | Self::U16
                | Self::U32
                | Self::U64
        )
    }

    /// Whether this is an unsigned integer scalar.
    pub fn is_unsigned_integer(&self) -> bool {
        matches!(self, Self::U8 | Self::U16 | Self::U32 | Self::U64)
    }

    /// Whether this is a numeric scalar (`i*`, `u*`, `f32`, `f64`).
    pub fn is_numeric_scalar(&self) -> bool {
        self.is_integer() || matches!(self, Self::F32 | Self::F64)
    }

    /// Inclusive integer range for integer scalars.
    pub fn integer_range(&self) -> Option<(i128, i128)> {
        Some(match self {
            Self::I8 => (i8::MIN as i128, i8::MAX as i128),
            Self::I16 => (i16::MIN as i128, i16::MAX as i128),
            Self::I32 => (i32::MIN as i128, i32::MAX as i128),
            Self::I64 => (i64::MIN as i128, i64::MAX as i128),
            Self::U8 => (0, u8::MAX as i128),
            Self::U16 => (0, u16::MAX as i128),
            Self::U32 => (0, u32::MAX as i128),
            Self::U64 => (0, u64::MAX as i128),
            _ => return None,
        })
    }

    /// Bit width for integer scalars.
    pub fn bit_width(&self) -> Option<u32> {
        Some(match self {
            Self::U8 | Self::I8 => 8,
            Self::U16 | Self::I16 => 16,
            Self::U32 | Self::I32 => 32,
            Self::U64 | Self::I64 => 64,
            _ => return None,
        })
    }
}

/// Resolved field type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    Builtin(BuiltinType),
    Enum(String),
    Bitmask(String),
    Struct(String),
    Array { element: Box<FieldType>, len: u32 },
    Optional { inner: Box<FieldType> },
}

impl FieldType {
    /// Canonical textual form used in shapes and metadata.
    pub fn canonical(&self) -> String {
        match self {
            Self::Builtin(builtin) => builtin.canonical(),
            Self::Enum(name) | Self::Bitmask(name) | Self::Struct(name) => name.clone(),
            Self::Array { element, len } => format!("{}[{len}]", element.canonical()),
            Self::Optional { inner } => format!("optional<{}>", inner.canonical()),
        }
    }
}

/// Field constraint and default values in canonical text form.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldConstraints {
    pub min: Option<String>,
    pub max: Option<String>,
    pub default: Option<String>,
}

/// Frozen memory layout of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeLayout {
    pub size: u32,
    pub align: u32,
}

/// Layout of one field inside a struct or component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLayout {
    pub name: String,
    pub type_name: String,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
    pub presence_offset: Option<u32>,
    pub value_offset: Option<u32>,
}

/// Resolved and laid-out struct/component field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledField {
    pub name: String,
    pub ty: FieldType,
    pub type_name: String,
    pub constraints: FieldConstraints,
    pub layout: FieldLayout,
}

/// Enum declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumType {
    pub type_id: u64,
    pub qualified_name: String,
    pub module: String,
    pub name: String,
    pub width: BuiltinType,
    pub values: Vec<EnumValue>,
}

/// One enum value with its raw numeric value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumValue {
    pub name: String,
    pub value: i128,
}

/// Bitmask declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmaskType {
    pub type_id: u64,
    pub qualified_name: String,
    pub module: String,
    pub name: String,
    pub width: BuiltinType,
    pub values: Vec<BitmaskValue>,
}

/// One bitmask flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmaskValue {
    pub name: String,
    pub bit: u32,
    pub raw: u64,
}

/// Struct declaration with computed layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructType {
    pub type_id: u64,
    pub qualified_name: String,
    pub module: String,
    pub name: String,
    pub fields: Vec<CompiledField>,
    pub layout: TypeLayout,
    pub layout_hash: String,
}

/// Migration edge declared on a versioned type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Migration {
    pub from: u32,
    pub to: u32,
}

/// Component declaration with computed layout and metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentType {
    pub type_id: u64,
    pub qualified_name: String,
    pub module: String,
    pub name: String,
    pub version: u32,
    pub derived: bool,
    pub fields: Vec<CompiledField>,
    pub layout: TypeLayout,
    pub layout_hash: String,
    pub migrations: Vec<Migration>,
}

/// Node authoring field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeField {
    pub name: String,
    pub type_name: String,
}

/// Default override for an exposed component field in a node type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeOverride {
    pub field: String,
    pub value: String,
}

/// Component use in a node type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeUse {
    pub component: String,
    pub expose: Vec<String>,
    pub overrides: Vec<NodeOverride>,
}

/// Node type declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeType {
    pub type_id: u64,
    pub qualified_name: String,
    pub module: String,
    pub name: String,
    pub version: u32,
    pub fields: Vec<NodeField>,
    pub uses: Vec<NodeUse>,
    pub children_allow: Vec<String>,
    pub migrations: Vec<Migration>,
}

/// One imported module declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDecl {
    pub module: String,
    pub version: u32,
}

/// Compiled schema module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledModule {
    pub name: String,
    pub version: u32,
    pub file: String,
    pub imports: Vec<ImportDecl>,
    pub enums: Vec<EnumType>,
    pub bitmasks: Vec<BitmaskType>,
    pub structs: Vec<StructType>,
    pub components: Vec<ComponentType>,
    pub nodes: Vec<NodeType>,
}

/// Result of compiling a set of schema sources.
#[derive(Debug, Clone, Default)]
pub struct CompiledSchema {
    pub modules: BTreeMap<String, CompiledModule>,
    pub diagnostics: Vec<Diagnostic>,
}

impl CompiledSchema {
    /// Whether any error diagnostic is present.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// Look up a component by qualified name.
    pub fn component(&self, qualified_name: &str) -> Option<&ComponentType> {
        self.modules
            .values()
            .flat_map(|m| m.components.iter())
            .find(|c| c.qualified_name == qualified_name)
    }

    /// Look up a component by stable TypeId.
    pub fn component_by_id(&self, type_id: u64) -> Option<&ComponentType> {
        self.modules
            .values()
            .flat_map(|m| m.components.iter())
            .find(|c| c.type_id == type_id)
    }
}
