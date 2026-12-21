//! Deterministic Rust, C#, and metadata code generation

use serde_json::{Value, json};

use crate::shape::{component_shape, field_shape, node_shape, type_id_hex};
use crate::types::{
    BitmaskType, BuiltinType, CompiledField, CompiledModule, ComponentType, FieldConstraints,
    FieldType,
};

/// Rust source file name for a module.
pub fn rust_file_name(module: &str) -> String {
    format!("{}.rs", snake_module(module))
}

/// C# source file name for a module.
pub fn csharp_file_name(module: &str) -> String {
    format!("{}.g.cs", csharp_file_stem(module))
}

/// Metadata JSON file name for a module.
pub fn metadata_file_name(module: &str) -> String {
    format!("{}.schema.json", snake_module(module))
}

fn snake_module(module: &str) -> String {
    module.replace('.', "_")
}

fn to_snake_case(name: &str) -> String {
    let mut out = String::new();
    let mut prev_lower_or_digit = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else {
            out.push(ch);
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

fn screaming(name: &str) -> String {
    to_snake_case(name).to_ascii_uppercase()
}

fn pascal_segment(segment: &str) -> String {
    let mut out = String::new();
    for part in segment.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn csharp_namespace(module: &str) -> String {
    let segments: Vec<String> = module.split('.').map(pascal_segment).collect();
    format!("Resonate.Schemas.{}", segments.join("."))
}

fn csharp_file_stem(module: &str) -> String {
    module
        .split('.')
        .map(pascal_segment)
        .collect::<Vec<_>>()
        .join("")
}

fn split_qualified(qualified: &str) -> (&str, &str) {
    qualified.rsplit_once('.').unwrap_or(("", qualified))
}

fn rust_type(ty: &FieldType, current_module: &str) -> String {
    match ty {
        FieldType::Builtin(builtin) => rust_builtin_type(builtin),
        FieldType::Enum(name) | FieldType::Bitmask(name) | FieldType::Struct(name) => {
            let (module, type_name) = split_qualified(name);
            if module == current_module {
                type_name.to_string()
            } else {
                format!("crate::{}::{type_name}", snake_module(module))
            }
        }
        FieldType::Array { element, len } => {
            format!("[{}; {len}]", rust_type(element, current_module))
        }
        FieldType::Optional { inner } => {
            format!(
                "resonate_schemas::Optional<{}>",
                rust_type(inner, current_module)
            )
        }
    }
}

fn rust_builtin_type(builtin: &BuiltinType) -> String {
    match builtin {
        BuiltinType::I8 => "i8".into(),
        BuiltinType::I16 => "i16".into(),
        BuiltinType::I32 => "i32".into(),
        BuiltinType::I64 => "i64".into(),
        BuiltinType::U8 => "u8".into(),
        BuiltinType::U16 => "u16".into(),
        BuiltinType::U32 => "u32".into(),
        BuiltinType::U64 => "u64".into(),
        BuiltinType::F32 => "f32".into(),
        BuiltinType::F64 => "f64".into(),
        BuiltinType::Bool => "u8".into(),
        BuiltinType::Vec2 => "resonate_math::Vec2".into(),
        BuiltinType::Vec3 => "resonate_math::Vec3".into(),
        BuiltinType::Vec4 => "resonate_math::Vec4".into(),
        BuiltinType::Quat => "resonate_math::Quat".into(),
        BuiltinType::Mat4 => "resonate_math::Mat4".into(),
        BuiltinType::Entity => "resonate_schemas::EntityHandle".into(),
        BuiltinType::Asset(_) => "resonate_schemas::AssetHandle".into(),
        BuiltinType::String => "resonate_schemas::StringHandle".into(),
        BuiltinType::Blob => "resonate_schemas::BlobHandle".into(),
    }
}

fn rust_builtin_variant(builtin: &BuiltinType) -> String {
    match builtin {
        BuiltinType::Asset(kind) => format!("Asset(\"{kind}\".to_string())"),
        other => {
            let canonical = other.canonical();
            let mut chars = canonical.chars();
            let mut out = String::new();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
            out
        }
    }
}

fn rust_field_type_literal(ty: &FieldType) -> String {
    match ty {
        FieldType::Builtin(builtin) => format!(
            "resonate_schemas::FieldType::Builtin(resonate_schemas::BuiltinType::{})",
            rust_builtin_variant(builtin)
        ),
        FieldType::Enum(name) => {
            format!("resonate_schemas::FieldType::Enum(\"{name}\".to_string())")
        }
        FieldType::Bitmask(name) => {
            format!("resonate_schemas::FieldType::Bitmask(\"{name}\".to_string())")
        }
        FieldType::Struct(name) => {
            format!("resonate_schemas::FieldType::Struct(\"{name}\".to_string())")
        }
        FieldType::Array { element, len } => format!(
            "resonate_schemas::FieldType::Array {{ element: Box::new({}), len: {len} }}",
            rust_field_type_literal(element)
        ),
        FieldType::Optional { inner } => format!(
            "resonate_schemas::FieldType::Optional {{ inner: Box::new({}) }}",
            rust_field_type_literal(inner)
        ),
    }
}

fn rust_option_string(value: &Option<String>) -> String {
    match value {
        Some(text) => format!("Some(\"{}\".to_string())", escape_string(text)),
        None => "None".to_string(),
    }
}

fn rust_option_u32(value: Option<u32>) -> String {
    match value {
        Some(number) => format!("Some({number})"),
        None => "None".to_string(),
    }
}

fn rust_constraints_literal(constraints: &FieldConstraints) -> String {
    format!(
        "resonate_schemas::FieldConstraints {{ min: {}, max: {}, default: {} }}",
        rust_option_string(&constraints.min),
        rust_option_string(&constraints.max),
        rust_option_string(&constraints.default),
    )
}

fn escape_string(text: &str) -> String {
    text.chars().flat_map(char::escape_default).collect()
}

fn rust_field_literal(field: &CompiledField) -> String {
    let layout = &field.layout;
    format!(
        "resonate_schemas::CompiledField {{ name: \"{}\".to_string(), ty: {}, type_name: \"{}\".to_string(), constraints: {}, layout: resonate_schemas::FieldLayout {{ name: \"{}\".to_string(), type_name: \"{}\".to_string(), offset: {}, size: {}, align: {}, presence_offset: {}, value_offset: {} }} }}",
        escape_string(&field.name),
        rust_field_type_literal(&field.ty),
        escape_string(&field.type_name),
        rust_constraints_literal(&field.constraints),
        escape_string(&layout.name),
        escape_string(&layout.type_name),
        layout.offset,
        layout.size,
        layout.align,
        rust_option_u32(layout.presence_offset),
        rust_option_u32(layout.value_offset),
    )
}

fn rust_fixed_type_doc(
    out: &mut String,
    name: &str,
    fields: &[CompiledField],
    layout: crate::types::TypeLayout,
    layout_hash: &str,
) {
    let size = layout.size;
    let align = layout.align;
    out.push_str(&format!(
        "    pub const {}_LAYOUT_HASH: &str = \"{layout_hash}\";\n\n",
        screaming(name)
    ));
    out.push_str("    const _: () = {\n");
    out.push_str("        use core::mem::{align_of, offset_of, size_of};\n");
    out.push_str(&format!(
        "        assert!(size_of::<{name}>() == {size});\n"
    ));
    out.push_str(&format!(
        "        assert!(align_of::<{name}>() == {align});\n"
    ));
    for field in fields {
        out.push_str(&format!(
            "        assert!(offset_of!({name}, {}) == {});\n",
            field.name, field.layout.offset
        ));
    }
    out.push_str("    };\n\n");
}

fn write_rust_struct(out: &mut String, name: &str, fields: &[CompiledField], module: &str) {
    out.push_str("    #[repr(C)]\n");
    out.push_str("    #[derive(Debug, Clone, Copy, PartialEq)]\n");
    out.push_str(&format!("    pub struct {name} {{\n"));
    for field in fields {
        out.push_str(&format!(
            "        pub {}: {},\n",
            field.name,
            rust_type(&field.ty, module)
        ));
    }
    out.push_str("    }\n\n");
}

/// Generate Rust source for a compiled module.
pub fn generate_rust(module: &CompiledModule) -> String {
    let mut out = String::new();
    out.push_str("// Generated by resonate-schemac. Do not edit.\n");
    out.push_str(&format!("pub mod {} {{\n", snake_module(&module.name)));
    out.push_str("    #![allow(dead_code, non_camel_case_types, clippy::all)]\n\n");

    for enum_ty in &module.enums {
        let width = rust_builtin_type(&enum_ty.width);
        out.push_str("    #[repr(transparent)]\n");
        out.push_str("    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]\n");
        out.push_str(&format!("    pub struct {}(pub {width});\n", enum_ty.name));
        out.push_str(&format!("    impl {} {{\n", enum_ty.name));
        for value in &enum_ty.values {
            out.push_str(&format!(
                "        pub const {}: Self = Self({});\n",
                screaming(&value.name),
                value.value
            ));
        }
        out.push_str("    }\n");
        out.push_str(&format!(
            "    pub const {}_TYPE_ID: u64 = 0x{:016x};\n\n",
            screaming(&enum_ty.name),
            enum_ty.type_id
        ));
    }

    for bitmask in &module.bitmasks {
        write_rust_bitmask(&mut out, bitmask);
    }

    for struct_ty in &module.structs {
        write_rust_struct(&mut out, &struct_ty.name, &struct_ty.fields, &module.name);
        out.push_str(&format!(
            "    pub const {}_TYPE_ID: u64 = 0x{:016x};\n",
            screaming(&struct_ty.name),
            struct_ty.type_id
        ));
        rust_fixed_type_doc(
            &mut out,
            &struct_ty.name,
            &struct_ty.fields,
            struct_ty.layout,
            &struct_ty.layout_hash,
        );
    }

    for component in &module.components {
        write_rust_component(&mut out, component, module);
    }

    if !module.components.is_empty() {
        out.push_str(
            "    pub fn register(registry: &mut resonate_schemas::SchemaRegistry) -> Result<(), resonate_schemas::RegistryError> {\n",
        );
        for component in &module.components {
            out.push_str(&format!(
                "        registry.register_component({}_descriptor())?;\n",
                to_snake_case(&component.name)
            ));
        }
        out.push_str("        Ok(())\n    }\n\n");
        for component in &module.components {
            write_rust_component_descriptor(&mut out, component);
        }
    }

    out.push_str("}\n");
    out
}

fn write_rust_bitmask(out: &mut String, bitmask: &BitmaskType) {
    let width = rust_builtin_type(&bitmask.width);
    let prefix = screaming(&bitmask.name);
    out.push_str("    #[repr(transparent)]\n");
    out.push_str("    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]\n");
    out.push_str(&format!("    pub struct {}(pub {width});\n", bitmask.name));
    out.push_str(&format!("    impl {} {{\n", bitmask.name));
    for value in &bitmask.values {
        out.push_str(&format!(
            "        pub const {}: Self = Self({});\n",
            screaming(&value.name),
            value.raw
        ));
    }
    out.push_str("    }\n");
    out.push_str(&format!(
        "    pub const {prefix}_TYPE_ID: u64 = 0x{:016x};\n\n",
        bitmask.type_id
    ));
}

fn write_rust_component(out: &mut String, component: &ComponentType, module: &CompiledModule) {
    write_rust_struct(out, &component.name, &component.fields, &module.name);
    let prefix = screaming(&component.name);
    out.push_str(&format!(
        "    pub const {prefix}_TYPE_ID: u64 = 0x{:016x};\n",
        component.type_id
    ));
    out.push_str(&format!(
        "    pub const {prefix}_VERSION: u32 = {};\n",
        component.version
    ));
    out.push_str(&format!(
        "    pub const {prefix}_DERIVED: bool = {};\n",
        component.derived
    ));
    if !component.migrations.is_empty() {
        let edges: Vec<String> = component
            .migrations
            .iter()
            .map(|m| format!("({}, {})", m.from, m.to))
            .collect();
        out.push_str(&format!(
            "    pub const {prefix}_MIGRATIONS: &[(u32, u32)] = &[{}];\n",
            edges.join(", ")
        ));
    }
    rust_fixed_type_doc(
        out,
        &component.name,
        &component.fields,
        component.layout,
        &component.layout_hash,
    );
}

fn write_rust_component_descriptor(out: &mut String, component: &ComponentType) {
    let fn_name = format!("{}_descriptor", to_snake_case(&component.name));
    let prefix = screaming(&component.name);
    out.push_str(&format!(
        "    fn {fn_name}() -> resonate_schemas::ComponentType {{\n"
    ));
    out.push_str("        resonate_schemas::ComponentType {\n");
    out.push_str(&format!("            type_id: {prefix}_TYPE_ID,\n"));
    out.push_str(&format!(
        "            qualified_name: \"{}\".to_string(),\n",
        escape_string(&component.qualified_name)
    ));
    out.push_str(&format!(
        "            module: \"{}\".to_string(),\n",
        escape_string(&component.module)
    ));
    out.push_str(&format!(
        "            name: \"{}\".to_string(),\n",
        escape_string(&component.name)
    ));
    out.push_str(&format!("            version: {prefix}_VERSION,\n"));
    out.push_str(&format!("            derived: {prefix}_DERIVED,\n"));
    if component.fields.is_empty() {
        out.push_str("            fields: vec![],\n");
    } else {
        out.push_str("            fields: vec![\n");
        for field in &component.fields {
            out.push_str(&format!("                {},\n", rust_field_literal(field)));
        }
        out.push_str("            ],\n");
    }
    out.push_str(&format!(
        "            layout: resonate_schemas::TypeLayout {{ size: {}, align: {} }},\n",
        component.layout.size, component.layout.align
    ));
    out.push_str(&format!(
        "            layout_hash: {prefix}_LAYOUT_HASH.to_string(),\n"
    ));
    if component.migrations.is_empty() {
        out.push_str("            migrations: vec![],\n");
    } else {
        let edges: Vec<String> = component
            .migrations
            .iter()
            .map(|m| {
                format!(
                    "resonate_schemas::Migration {{ from: {}, to: {} }}",
                    m.from, m.to
                )
            })
            .collect();
        out.push_str(&format!(
            "            migrations: vec![{}],\n",
            edges.join(", ")
        ));
    }
    out.push_str("        }\n    }\n\n");
}

fn csharp_type(ty: &FieldType) -> String {
    match ty {
        FieldType::Builtin(builtin) => match builtin {
            BuiltinType::I8 => "sbyte".into(),
            BuiltinType::I16 => "short".into(),
            BuiltinType::I32 => "int".into(),
            BuiltinType::I64 => "long".into(),
            BuiltinType::U8 | BuiltinType::Bool => "byte".into(),
            BuiltinType::U16 => "ushort".into(),
            BuiltinType::U32 => "uint".into(),
            BuiltinType::U64 => "ulong".into(),
            BuiltinType::F32 => "float".into(),
            BuiltinType::F64 => "double".into(),
            BuiltinType::Vec2 => "global::Resonate.Math.Vec2".into(),
            BuiltinType::Vec3 => "global::Resonate.Math.Vec3".into(),
            BuiltinType::Vec4 => "global::Resonate.Math.Vec4".into(),
            BuiltinType::Quat => "global::Resonate.Math.Quat".into(),
            BuiltinType::Mat4 => "global::Resonate.Math.Mat4".into(),
            BuiltinType::Entity => "global::Resonate.Contracts.EntityHandle".into(),
            BuiltinType::Asset(_) => "global::Resonate.Contracts.AssetHandle".into(),
            BuiltinType::String => "global::Resonate.Contracts.StringHandle".into(),
            BuiltinType::Blob => "global::Resonate.Contracts.BlobHandle".into(),
        },
        FieldType::Enum(name) | FieldType::Bitmask(name) | FieldType::Struct(name) => {
            let (module, type_name) = split_qualified(name);
            format!("global::{}.{type_name}", csharp_namespace(module))
        }
        FieldType::Array { .. } => "byte".into(),
        FieldType::Optional { inner } => {
            format!(
                "global::Resonate.Contracts.Optional<{}>",
                csharp_type(inner)
            )
        }
    }
}

fn csharp_array_type(field_type: &FieldType, base_name: &str, helpers: &mut String) -> String {
    match field_type {
        FieldType::Array { element, len } => {
            let (element_type, _) = match element.as_ref() {
                FieldType::Array { .. } => {
                    let inner_name = format!("{base_name}_Inner");
                    let inner = csharp_array_type(element, &inner_name, helpers);
                    (inner, true)
                }
                other => (csharp_type(other), false),
            };
            helpers.push_str(&format!(
                "    [InlineArray({len})]\n    public struct {base_name}\n    {{\n        private {element_type} _element0;\n    }}\n\n"
            ));
            base_name.to_string()
        }
        other => csharp_type(other),
    }
}

fn write_csharp_type(
    out: &mut String,
    name: &str,
    fields: &[CompiledField],
    layout: crate::types::TypeLayout,
    helpers: &mut String,
) {
    out.push_str("    [StructLayout(LayoutKind.Sequential)]\n");
    out.push_str(&format!("    public struct {name}\n    {{\n"));
    for field in fields {
        let field_type = match &field.ty {
            FieldType::Array { .. } => {
                csharp_array_type(&field.ty, &format!("{name}_{}_Array", field.name), helpers)
            }
            other => csharp_type(other),
        };
        out.push_str(&format!("        public {field_type} {};\n", field.name));
    }
    out.push_str("    }\n\n");
    out.push_str(&format!("    public static class {name}Layout\n    {{\n"));
    out.push_str(&format!(
        "        public const int Size = {};\n",
        layout.size
    ));
    out.push_str(&format!(
        "        public const int Align = {};\n",
        layout.align
    ));
    for field in fields {
        out.push_str(&format!(
            "        public const int Offset{} = {};\n",
            pascal_segment(&field.name),
            field.layout.offset
        ));
    }
    out.push_str("        public static void Verify()\n        {\n");
    out.push_str(&format!(
        "            if (Marshal.SizeOf<{name}>() != Size) throw new InvalidOperationException(\"{name} size mismatch\");\n"
    ));
    for field in fields {
        out.push_str(&format!(
            "            if ((int)Marshal.OffsetOf<{name}>(nameof({name}.{})) != Offset{}) throw new InvalidOperationException(\"{name}.{} offset mismatch\");\n",
            field.name,
            pascal_segment(&field.name),
            field.name
        ));
    }
    out.push_str("        }\n    }\n\n");
    let _ = helpers;
}

/// Generate C# source for a compiled module.
pub fn generate_csharp(module: &CompiledModule) -> String {
    let mut out = String::new();
    let mut helpers = String::new();
    out.push_str("// Generated by resonate-schemac. Do not edit.\n");
    out.push_str("#nullable enable\n");
    out.push_str("using System;\n");
    out.push_str("using System.Runtime.CompilerServices;\n");
    out.push_str("using System.Runtime.InteropServices;\n\n");
    out.push_str(&format!(
        "namespace {};\n\n",
        csharp_namespace(&module.name)
    ));

    for enum_ty in &module.enums {
        let width = csharp_enum_width(&enum_ty.width);
        out.push_str(&format!("public enum {} : {width}\n{{\n", enum_ty.name));
        for value in &enum_ty.values {
            out.push_str(&format!("    {} = {},\n", value.name, value.value));
        }
        out.push_str("}\n\n");
        out.push_str(&format!(
            "public static class {}Meta\n{{\n    public const ulong TypeId = 0x{:016x}UL;\n}}\n\n",
            enum_ty.name, enum_ty.type_id
        ));
    }

    for bitmask in &module.bitmasks {
        let width = csharp_enum_width(&bitmask.width);
        out.push_str("[Flags]\n");
        out.push_str(&format!("public enum {} : {width}\n{{\n", bitmask.name));
        for value in &bitmask.values {
            out.push_str(&format!("    {} = {},\n", value.name, value.raw));
        }
        out.push_str("}\n\n");
        out.push_str(&format!(
            "public static class {}Meta\n{{\n    public const ulong TypeId = 0x{:016x}UL;\n}}\n\n",
            bitmask.name, bitmask.type_id
        ));
    }

    for struct_ty in &module.structs {
        write_csharp_type(
            &mut out,
            &struct_ty.name,
            &struct_ty.fields,
            struct_ty.layout,
            &mut helpers,
        );
        out.push_str(&format!(
            "public static class {}Meta\n{{\n    public const ulong TypeId = 0x{:016x}UL;\n    public const string LayoutHash = \"{}\";\n}}\n\n",
            struct_ty.name, struct_ty.type_id, struct_ty.layout_hash
        ));
    }

    for component in &module.components {
        write_csharp_type(
            &mut out,
            &component.name,
            &component.fields,
            component.layout,
            &mut helpers,
        );
        out.push_str(&format!(
            "public static class {}Meta\n{{\n    public const ulong TypeId = 0x{:016x}UL;\n    public const uint Version = {};\n    public const bool Derived = {};\n    public const string LayoutHash = \"{}\";\n}}\n\n",
            component.name,
            component.type_id,
            component.version,
            if component.derived { "true" } else { "false" },
            component.layout_hash
        ));
    }

    if !helpers.is_empty() {
        out.push_str(&helpers);
    }
    out
}

fn csharp_enum_width(builtin: &BuiltinType) -> &'static str {
    match builtin {
        BuiltinType::I8 => "sbyte",
        BuiltinType::I16 => "short",
        BuiltinType::I32 => "int",
        BuiltinType::I64 => "long",
        BuiltinType::U8 => "byte",
        BuiltinType::U16 => "ushort",
        BuiltinType::U32 => "uint",
        BuiltinType::U64 => "ulong",
        _ => "byte",
    }
}

/// Build editor metadata for a compiled module.
pub fn generate_metadata(module: &CompiledModule) -> Value {
    json!({
        "module": module.name,
        "version": module.version,
        "imports": module.imports.iter().map(|import| json!({
            "module": import.module,
            "version": import.version,
        })).collect::<Vec<_>>(),
        "enums": module.enums.iter().map(|enum_ty| json!({
            "type_id": type_id_hex(enum_ty.type_id),
            "qualified_name": enum_ty.qualified_name,
            "name": enum_ty.name,
            "width": enum_ty.width.canonical(),
            "values": enum_ty.values.iter().map(|value| json!({
                "name": value.name,
                "value": value.value.to_string(),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "bitmasks": module.bitmasks.iter().map(|bitmask| json!({
            "type_id": type_id_hex(bitmask.type_id),
            "qualified_name": bitmask.qualified_name,
            "name": bitmask.name,
            "width": bitmask.width.canonical(),
            "values": bitmask.values.iter().map(|value| json!({
                "name": value.name,
                "bit": value.bit,
                "raw": value.raw.to_string(),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "structs": module.structs.iter().map(|struct_ty| json!({
            "type_id": type_id_hex(struct_ty.type_id),
            "qualified_name": struct_ty.qualified_name,
            "name": struct_ty.name,
            "layout": { "size": struct_ty.layout.size, "align": struct_ty.layout.align },
            "layout_hash": struct_ty.layout_hash,
            "fields": struct_ty.fields.iter().map(field_shape).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "components": module.components.iter().map(|component| {
            let mut shape = component_shape(component);
            if let Some(object) = shape.as_object_mut() {
                object.insert("qualified_name".into(), json!(component.qualified_name));
                object.insert("name".into(), json!(component.name));
                object.insert("module".into(), json!(component.module));
            }
            shape
        }).collect::<Vec<_>>(),
        "nodes": module.nodes.iter().map(|node| {
            let mut shape = node_shape(node);
            if let Some(object) = shape.as_object_mut() {
                object.insert("qualified_name".into(), json!(node.qualified_name));
                object.insert("name".into(), json!(node.name));
                object.insert("module".into(), json!(node.module));
            }
            shape
        }).collect::<Vec<_>>(),
    })
}

/// Serialize module metadata as deterministic pretty JSON.
pub fn generate_metadata_json(module: &CompiledModule) -> String {
    let mut text =
        serde_json::to_string_pretty(&generate_metadata(module)).expect("metadata serializes");
    text.push('\n');
    text
}
