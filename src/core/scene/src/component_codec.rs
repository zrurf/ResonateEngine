//! Schema-driven encoding of generic scene component fields into ECS payloads.
//!
//! Text field values from `.rscene` documents are parsed according to the
//! registered `FieldType` and written into the byte offsets declared by the
//! compiled component layout. Supported field types are builtin numeric
//! scalars, booleans, `vec2`/`vec3`/`vec4`, `quat`, `mat4`, handle-like fields
//! (`entity`, `string`, `blob`, `asset:*`), enums, bitmasks, structs, arrays
//! and optionals.
//!
//! Struct values use `{ name=value, ... }` syntax, array values use
//! `[value, ...]` with one entry per declared element, and unnamed optional
//! fields (or an empty optional text) encode as absent. Composite values
//! recurse through registered `StructType` descriptors and mirror the schema
//! compiler's alignment rules.

use std::collections::BTreeMap;

use resonate_schemas::{
    BitmaskType, BuiltinType, CompiledField, ComponentType, EnumType, FieldType, SchemaRegistry,
};

use crate::document::{SceneComponent, SceneError};

/// Maximum nested struct depth accepted while encoding one component.
const MAX_STRUCT_DEPTH: usize = 32;

/// Encode one generic scene component into its ECS component payload.
///
/// Returns `Ok(None)` when the schema descriptor declares no fields (opaque
/// built-in components such as `render.MeshInstance`); those stay document-side
/// data and are not written into ECS storage.
pub fn encode_scene_component(
    component: &SceneComponent,
    descriptor: &ComponentType,
    registry: &SchemaRegistry,
) -> Result<Option<Vec<u8>>, SceneError> {
    if descriptor.fields.is_empty() {
        return Ok(None);
    }
    let size = descriptor.layout.size as usize;
    if size == 0 {
        return Err(SceneError::InvalidComponentValue {
            component: component.type_name.clone(),
            field: String::new(),
            reason: "component layout size is zero".to_string(),
        });
    }
    let codec = Codec {
        component,
        registry,
    };
    let mut payload = vec![0u8; size];
    codec.encode_fields(&descriptor.fields, &component.fields, "", &mut payload, 0)?;
    Ok(Some(payload))
}

struct Codec<'a> {
    component: &'a SceneComponent,
    registry: &'a SchemaRegistry,
}

impl Codec<'_> {
    fn invalid(&self, field: &str, reason: String) -> SceneError {
        SceneError::InvalidComponentValue {
            component: self.component.type_name.clone(),
            field: field.to_string(),
            reason,
        }
    }

    fn missing(&self, field: &str) -> SceneError {
        SceneError::MissingComponentField {
            component: self.component.type_name.clone(),
            field: field.to_string(),
        }
    }

    fn unsupported(&self, field: &str, ty: &FieldType) -> SceneError {
        SceneError::UnsupportedComponentField {
            component: self.component.type_name.clone(),
            field: field.to_string(),
            type_name: ty.canonical(),
        }
    }

    fn encode_fields(
        &self,
        fields: &[CompiledField],
        values: &BTreeMap<String, String>,
        prefix: &str,
        out: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        for field in fields {
            let path = join_path(prefix, &field.name);
            let value = match values.get(&field.name) {
                Some(value) => value.as_str(),
                None => match field.constraints.default.as_deref() {
                    Some(default) => default,
                    None if matches!(field.ty, FieldType::Optional { .. }) => "",
                    None => return Err(self.missing(&path)),
                },
            };
            self.encode_field(field, value, &path, out, depth)?;
        }
        Ok(())
    }

    fn encode_field(
        &self,
        field: &CompiledField,
        value: &str,
        path: &str,
        out: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        let offset = field.layout.offset as usize;
        let size = field.layout.size as usize;
        let Some(end) = offset.checked_add(size) else {
            return Err(self.invalid(
                path,
                format!("layout offset {offset} and size {size} overflow"),
            ));
        };
        if end > out.len() {
            return Err(self.invalid(
                path,
                format!(
                    "layout range {offset}..{end} does not fit {} bytes",
                    out.len()
                ),
            ));
        }
        self.encode_value_at(&field.ty, value, path, &mut out[offset..end], depth)
    }

    /// Encode one value of type `ty` into `slot`, whose length is the declared
    /// storage size of that value (offsets inside the slot are slot-relative).
    fn encode_value_at(
        &self,
        ty: &FieldType,
        value: &str,
        path: &str,
        slot: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        match ty {
            FieldType::Struct(name) => self.encode_struct(name, value, path, slot, depth),
            FieldType::Array { element, len } => {
                self.encode_array(element, *len, value, path, slot, depth)
            }
            FieldType::Optional { inner } => self.encode_optional(inner, value, path, slot, depth),
            _ => {
                let bytes = self.encode_scalar(ty, value, path)?;
                if bytes.len() > slot.len() {
                    return Err(self.invalid(
                        path,
                        format!(
                            "encoded {} bytes exceeds field size {}",
                            bytes.len(),
                            slot.len()
                        ),
                    ));
                }
                slot[..bytes.len()].copy_from_slice(&bytes);
                Ok(())
            }
        }
    }

    fn encode_struct(
        &self,
        name: &str,
        value: &str,
        path: &str,
        slot: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        if depth >= MAX_STRUCT_DEPTH {
            return Err(self.invalid(
                path,
                format!("struct nesting exceeds depth limit {MAX_STRUCT_DEPTH}"),
            ));
        }
        let Some(struct_type) = self.registry.struct_by_name(name) else {
            return Err(self.invalid(path, format!("struct type '{name}' is not registered")));
        };
        let struct_size = struct_type.layout.size as usize;
        if struct_size > slot.len() {
            return Err(self.invalid(
                path,
                format!(
                    "struct '{name}' size {struct_size} exceeds field size {}",
                    slot.len()
                ),
            ));
        }
        let fields = parse_struct_map(value).map_err(|reason| self.invalid(path, reason))?;
        for key in fields.keys() {
            if !struct_type.fields.iter().any(|field| &field.name == key) {
                return Err(self.invalid(
                    &join_path(path, key),
                    format!("unknown field on struct '{name}'"),
                ));
            }
        }
        let mut buffer = vec![0u8; struct_size];
        self.encode_fields(&struct_type.fields, &fields, path, &mut buffer, depth + 1)?;
        slot[..struct_size].copy_from_slice(&buffer);
        Ok(())
    }

    fn encode_array(
        &self,
        element: &FieldType,
        len: u32,
        value: &str,
        path: &str,
        slot: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        let info = self.type_layout_info(element, path)?;
        let element_size = info.size as usize;
        let expected = element_size
            .checked_mul(len as usize)
            .ok_or_else(|| self.invalid(path, "array layout size overflows".to_string()))?;
        if expected != slot.len() {
            return Err(self.invalid(
                path,
                format!(
                    "array of {len} * {element_size} bytes does not match field size {}",
                    slot.len()
                ),
            ));
        }
        let elements = parse_array_elements(value).map_err(|reason| self.invalid(path, reason))?;
        if elements.len() != len as usize {
            return Err(self.invalid(
                path,
                format!("expected {len} array elements, got {}", elements.len()),
            ));
        }
        for (index, element_value) in elements.iter().enumerate() {
            let start = index * element_size;
            let end = start + element_size;
            let element_path = format!("{path}[{index}]");
            self.encode_value_at(
                element,
                element_value.trim(),
                &element_path,
                &mut slot[start..end],
                depth,
            )?;
        }
        Ok(())
    }

    fn encode_optional(
        &self,
        inner: &FieldType,
        value: &str,
        path: &str,
        slot: &mut [u8],
        depth: usize,
    ) -> Result<(), SceneError> {
        let info = self.type_layout_info(inner, path)?;
        let align = info.align.max(1);
        let value_offset = align_up(1, align)
            .ok_or_else(|| self.invalid(path, "optional layout overflows".to_string()))?;
        let total = value_offset
            .checked_add(info.size as usize)
            .and_then(|end| align_up(end, align))
            .ok_or_else(|| self.invalid(path, "optional layout overflows".to_string()))?;
        if total > slot.len() || slot.is_empty() {
            return Err(self.invalid(
                path,
                format!(
                    "optional layout size {total} does not fit field size {}",
                    slot.len()
                ),
            ));
        }
        let token = value.trim();
        if token.is_empty() {
            return Ok(());
        }
        slot[0] = 1;
        let end = value_offset + info.size as usize;
        self.encode_value_at(inner, token, path, &mut slot[value_offset..end], depth)
    }

    /// Compute the schema layout of an arbitrary field type, mirroring the
    /// schema compiler's alignment rules.
    fn type_layout_info(&self, ty: &FieldType, path: &str) -> Result<TypeLayoutInfo, SceneError> {
        match ty {
            FieldType::Builtin(builtin) => {
                let (size, align) = builtin.size_align();
                Ok(TypeLayoutInfo { size, align })
            }
            FieldType::Enum(name) => {
                let Some(enum_type) = self.registry.enum_by_name(name) else {
                    return Err(self.invalid(path, format!("enum type '{name}' is not registered")));
                };
                let (size, align) = enum_type.width.size_align();
                Ok(TypeLayoutInfo { size, align })
            }
            FieldType::Bitmask(name) => {
                let Some(bitmask) = self.registry.bitmask_by_name(name) else {
                    return Err(
                        self.invalid(path, format!("bitmask type '{name}' is not registered"))
                    );
                };
                let (size, align) = bitmask.width.size_align();
                Ok(TypeLayoutInfo { size, align })
            }
            FieldType::Struct(name) => {
                let Some(struct_type) = self.registry.struct_by_name(name) else {
                    return Err(
                        self.invalid(path, format!("struct type '{name}' is not registered"))
                    );
                };
                Ok(TypeLayoutInfo {
                    size: struct_type.layout.size,
                    align: struct_type.layout.align,
                })
            }
            FieldType::Array { element, len } => {
                let info = self.type_layout_info(element, path)?;
                let size = info
                    .size
                    .checked_mul(*len)
                    .ok_or_else(|| self.invalid(path, "array size overflows u32".to_string()))?;
                Ok(TypeLayoutInfo {
                    size,
                    align: info.align,
                })
            }
            FieldType::Optional { inner } => {
                let info = self.type_layout_info(inner, path)?;
                let align = info.align.max(1);
                let value_offset = align_up(1, align)
                    .ok_or_else(|| self.invalid(path, "optional layout overflows".to_string()))?;
                let total = value_offset
                    .checked_add(info.size as usize)
                    .and_then(|end| align_up(end, align))
                    .ok_or_else(|| self.invalid(path, "optional layout overflows".to_string()))?;
                let size = u32::try_from(total)
                    .map_err(|_| self.invalid(path, "optional size overflows u32".to_string()))?;
                Ok(TypeLayoutInfo { size, align })
            }
        }
    }

    fn encode_scalar(
        &self,
        ty: &FieldType,
        value: &str,
        path: &str,
    ) -> Result<Vec<u8>, SceneError> {
        let invalid = |reason: String| self.invalid(path, reason);
        match ty {
            FieldType::Builtin(builtin) => encode_builtin(builtin, value, &invalid),
            FieldType::Enum(name) => {
                let Some(enum_type) = self.registry.enum_by_name(name) else {
                    return Err(invalid(format!("enum type '{name}' is not registered")));
                };
                encode_enum(enum_type, value, &invalid)
            }
            FieldType::Bitmask(name) => {
                let Some(bitmask) = self.registry.bitmask_by_name(name) else {
                    return Err(invalid(format!("bitmask type '{name}' is not registered")));
                };
                encode_bitmask(bitmask, value, &invalid)
            }
            other => Err(self.unsupported(path, other)),
        }
    }
}

/// Storage size and natural alignment of one schema field type.
struct TypeLayoutInfo {
    size: u32,
    align: u32,
}

fn align_up(value: usize, align: u32) -> Option<usize> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    let align = align as usize;
    value
        .checked_add(align - 1)
        .map(|rounded| rounded & !(align - 1))
}

fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

/// Parse `{ name=value, ... }` struct text into authored field values.
fn parse_struct_map(value: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = value.trim();
    let Some(inner) = trimmed
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return Err(format!(
            "expected struct '{{ name=value, ... }}', got '{value}'"
        ));
    };
    let mut fields = BTreeMap::new();
    if inner.trim().is_empty() {
        return Ok(fields);
    }
    for entry in split_top_level(inner)? {
        let entry = entry.trim();
        if entry.is_empty() {
            return Err(format!("empty field entry in struct '{value}'"));
        }
        let Some((name, raw)) = entry.split_once('=') else {
            return Err(format!("expected 'name=value' struct entry, got '{entry}'"));
        };
        let name = name.trim();
        if name.is_empty()
            || name.contains(char::is_whitespace)
            || name.contains(['{', '}', '[', ']', '='])
        {
            return Err(format!("invalid struct field name '{name}'"));
        }
        let raw = raw.trim();
        if fields.insert(name.to_string(), raw.to_string()).is_some() {
            return Err(format!("duplicate struct field '{name}'"));
        }
    }
    Ok(fields)
}

/// Parse `[value, ...]` array text into raw element values.
fn parse_array_elements(value: &str) -> Result<Vec<&str>, String> {
    let trimmed = value.trim();
    let Some(inner) = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return Err(format!("expected array '[value, ...]', got '{value}'"));
    };
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut elements = Vec::new();
    for part in split_top_level(inner)? {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("empty element in array '{value}'"));
        }
        elements.push(part);
    }
    Ok(elements)
}

/// Split text on `,` outside nested `{}`/`[]` delimiters.
fn split_top_level(text: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, character) in text.char_indices() {
        match character {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced closing brace or bracket in value".to_string())?;
            }
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("unbalanced brace or bracket in value".to_string());
    }
    parts.push(&text[start..]);
    Ok(parts)
}

fn encode_builtin(
    builtin: &BuiltinType,
    value: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    if builtin.is_integer() {
        let type_name = builtin.canonical();
        let range = builtin
            .integer_range()
            .expect("integer builtin exposes an integer range");
        let parsed = parse_integer(value, range, &type_name, invalid)?;
        return encode_integral(parsed, builtin, invalid);
    }
    match builtin {
        BuiltinType::F32 => {
            let parsed = value
                .trim()
                .parse::<f32>()
                .map_err(|_| invalid(format!("expected f32, got '{value}'")))?;
            if !parsed.is_finite() {
                return Err(invalid(format!("f32 must be finite, got '{value}'")));
            }
            Ok(parsed.to_ne_bytes().to_vec())
        }
        BuiltinType::F64 => {
            let parsed = value
                .trim()
                .parse::<f64>()
                .map_err(|_| invalid(format!("expected f64, got '{value}'")))?;
            if !parsed.is_finite() {
                return Err(invalid(format!("f64 must be finite, got '{value}'")));
            }
            Ok(parsed.to_ne_bytes().to_vec())
        }
        BuiltinType::Bool => match value.trim() {
            "true" | "1" => Ok(vec![1u8]),
            "false" | "0" => Ok(vec![0u8]),
            other => Err(invalid(format!("expected bool, got '{other}'"))),
        },
        BuiltinType::Vec2 => encode_floats::<2>(value, invalid),
        BuiltinType::Vec3 => encode_floats::<3>(value, invalid),
        BuiltinType::Vec4 | BuiltinType::Quat => encode_floats::<4>(value, invalid),
        BuiltinType::Mat4 => encode_floats::<16>(value, invalid),
        BuiltinType::Entity | BuiltinType::Asset(_) | BuiltinType::String | BuiltinType::Blob => {
            encode_handle(value, invalid)
        }
        other => Err(invalid(format!(
            "unsupported builtin type '{}'",
            other.canonical()
        ))),
    }
}

fn encode_enum(
    enum_type: &EnumType,
    value: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    if !enum_type.width.is_integer() {
        return Err(invalid(format!(
            "enum '{}' has non-integer width '{}'",
            enum_type.qualified_name,
            enum_type.width.canonical()
        )));
    }
    let token = value.trim();
    let parsed = match enum_type.values.iter().find(|entry| entry.name == token) {
        Some(entry) => entry.value,
        None => token.parse::<i128>().map_err(|_| {
            invalid(format!(
                "unknown value '{value}' for enum '{}'",
                enum_type.qualified_name
            ))
        })?,
    };
    encode_integral(parsed, &enum_type.width, invalid)
}

fn encode_bitmask(
    bitmask: &BitmaskType,
    value: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    if !bitmask.width.is_integer() {
        return Err(invalid(format!(
            "bitmask '{}' has non-integer width '{}'",
            bitmask.qualified_name,
            bitmask.width.canonical()
        )));
    }
    let mut combined: u64 = 0;
    for token in value
        .split(|character: char| character == '|' || character == ',' || character.is_whitespace())
        .filter(|token| !token.is_empty())
    {
        if let Some(flag) = bitmask.values.iter().find(|entry| entry.name == token) {
            combined |= flag.raw;
        } else if let Some(raw) = parse_u64_literal(token) {
            combined |= raw;
        } else {
            return Err(invalid(format!(
                "unknown flag '{token}' for bitmask '{}'",
                bitmask.qualified_name
            )));
        }
    }
    encode_integral(combined as i128, &bitmask.width, invalid)
}

fn encode_integral(
    value: i128,
    builtin: &BuiltinType,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    let range = builtin.integer_range().ok_or_else(|| {
        invalid(format!(
            "type '{}' is not an integer width",
            builtin.canonical()
        ))
    })?;
    if value < range.0 || value > range.1 {
        return Err(invalid(format!(
            "value {value} is outside {}..={}",
            range.0, range.1
        )));
    }
    let bytes = match builtin {
        BuiltinType::I8 => (value as i8).to_ne_bytes().to_vec(),
        BuiltinType::I16 => (value as i16).to_ne_bytes().to_vec(),
        BuiltinType::I32 => (value as i32).to_ne_bytes().to_vec(),
        BuiltinType::I64 => (value as i64).to_ne_bytes().to_vec(),
        BuiltinType::U8 => (value as u8).to_ne_bytes().to_vec(),
        BuiltinType::U16 => (value as u16).to_ne_bytes().to_vec(),
        BuiltinType::U32 => (value as u32).to_ne_bytes().to_vec(),
        BuiltinType::U64 => (value as u64).to_ne_bytes().to_vec(),
        other => {
            return Err(invalid(format!(
                "type '{}' is not an integer width",
                other.canonical()
            )));
        }
    };
    Ok(bytes)
}

fn encode_handle(
    value: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    let token = value.trim();
    if token.is_empty() {
        return Ok(vec![0u8; 8]);
    }
    let Some((index, generation)) = token.split_once(':') else {
        return Err(invalid(format!(
            "expected handle 'index:generation', got '{value}'"
        )));
    };
    let index = index
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid(format!("invalid handle index in '{value}'")))?;
    let generation = generation
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid(format!("invalid handle generation in '{value}'")))?;
    let mut bytes = Vec::with_capacity(8);
    bytes.extend_from_slice(&index.to_ne_bytes());
    bytes.extend_from_slice(&generation.to_ne_bytes());
    Ok(bytes)
}

fn parse_u64_literal(token: &str) -> Option<u64> {
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        token.parse::<u64>().ok()
    }
}

fn parse_integer(
    value: &str,
    range: (i128, i128),
    type_name: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<i128, SceneError> {
    let parsed = value
        .trim()
        .parse::<i128>()
        .map_err(|_| invalid(format!("expected {type_name}, got '{value}'")))?;
    if parsed < range.0 || parsed > range.1 {
        return Err(invalid(format!(
            "value {parsed} is outside {}..={}",
            range.0, range.1
        )));
    }
    Ok(parsed)
}

fn encode_floats<const N: usize>(
    value: &str,
    invalid: &impl Fn(String) -> SceneError,
) -> Result<Vec<u8>, SceneError> {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    if tokens.len() != N {
        return Err(invalid(format!(
            "expected {N} floats, got {}",
            tokens.len()
        )));
    }
    let mut bytes = Vec::with_capacity(N * 4);
    for token in tokens {
        let parsed = token
            .parse::<f32>()
            .map_err(|_| invalid(format!("expected float, got '{token}'")))?;
        if !parsed.is_finite() {
            return Err(invalid(format!("float must be finite, got '{token}'")));
        }
        bytes.extend_from_slice(&parsed.to_ne_bytes());
    }
    Ok(bytes)
}
