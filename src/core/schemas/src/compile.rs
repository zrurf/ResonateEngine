//! Schema compilation: model validation, layout computation, and descriptors

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::diagnostic::DiagnosticBag;
use crate::parse::{self, RawBitmask, RawComponent, RawEnum, RawField, RawModule};
use crate::types::{
    BitmaskType, BitmaskValue, BuiltinType, CompiledField, CompiledModule, CompiledSchema,
    ComponentType, EnumType, EnumValue, FieldConstraints, FieldLayout, FieldType, ImportDecl,
    Migration, NodeField, NodeOverride, NodeType, NodeUse, StructType, TypeLayout, stable_type_id,
};
use crate::xml::Pos;

/// A schema source file passed to the compiler.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub name: String,
    pub text: String,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolKind {
    Enum,
    Bitmask,
    Struct,
    Component,
    Node,
}

#[derive(Debug, Clone)]
struct Symbol {
    kind: SymbolKind,
    qualified: String,
}

#[derive(Debug, Clone)]
struct ResolvedField {
    name: String,
    ty: FieldType,
    type_name: String,
    constraints: FieldConstraints,
    pos: Pos,
    file: String,
}

#[derive(Debug, Clone)]
struct StructDef {
    fields: Vec<ResolvedField>,
}

#[derive(Debug, Clone)]
struct LayoutFailure {
    file: String,
    pos: Pos,
    code: &'static str,
    message: String,
}

#[derive(Debug, Clone)]
struct TypeLayoutInfo {
    size: u32,
    align: u32,
    presence_offset: Option<u32>,
    value_offset: Option<u32>,
}

#[derive(Debug, Clone)]
struct StructLayoutResult {
    layout: TypeLayout,
    fields: Vec<CompiledField>,
    layout_hash: String,
}

struct LayoutCtx<'a> {
    struct_defs: &'a BTreeMap<String, StructDef>,
    enums: &'a BTreeMap<String, EnumType>,
    bitmasks: &'a BTreeMap<String, BitmaskType>,
    cache: BTreeMap<String, Result<StructLayoutResult, LayoutFailure>>,
    visiting: Vec<String>,
}

impl LayoutCtx<'_> {
    fn layout_struct(
        &mut self,
        qualified: &str,
        ref_file: &str,
        ref_pos: Pos,
    ) -> Result<StructLayoutResult, LayoutFailure> {
        if let Some(cached) = self.cache.get(qualified) {
            return cached.clone();
        }
        if self.visiting.iter().any(|name| name == qualified) {
            return Err(LayoutFailure {
                file: ref_file.to_string(),
                pos: ref_pos,
                code: "schema.recursive-type",
                message: format!("recursive type cycle involving '{qualified}'"),
            });
        }
        let Some(def) = self.struct_defs.get(qualified) else {
            return Err(LayoutFailure {
                file: ref_file.to_string(),
                pos: ref_pos,
                code: "schema.unknown-type",
                message: format!("unknown struct type '{qualified}'"),
            });
        };
        self.visiting.push(qualified.to_string());
        let result = layout_field_list(&def.fields, self);
        self.visiting.pop();
        if result.is_ok() {
            self.cache.insert(qualified.to_string(), result.clone());
        }
        result
    }

    fn type_layout_info(
        &mut self,
        ty: &FieldType,
        ref_file: &str,
        ref_pos: Pos,
    ) -> Result<TypeLayoutInfo, LayoutFailure> {
        match ty {
            FieldType::Builtin(builtin) => {
                let (size, align) = builtin.size_align();
                Ok(TypeLayoutInfo {
                    size,
                    align,
                    presence_offset: None,
                    value_offset: None,
                })
            }
            FieldType::Enum(name) => {
                let Some(enum_ty) = self.enums.get(name) else {
                    return Err(LayoutFailure {
                        file: ref_file.to_string(),
                        pos: ref_pos,
                        code: "schema.unknown-type",
                        message: format!("unknown enum type '{name}'"),
                    });
                };
                let (size, align) = enum_ty.width.size_align();
                Ok(TypeLayoutInfo {
                    size,
                    align,
                    presence_offset: None,
                    value_offset: None,
                })
            }
            FieldType::Bitmask(name) => {
                let Some(bitmask) = self.bitmasks.get(name) else {
                    return Err(LayoutFailure {
                        file: ref_file.to_string(),
                        pos: ref_pos,
                        code: "schema.unknown-type",
                        message: format!("unknown bitmask type '{name}'"),
                    });
                };
                let (size, align) = bitmask.width.size_align();
                Ok(TypeLayoutInfo {
                    size,
                    align,
                    presence_offset: None,
                    value_offset: None,
                })
            }
            FieldType::Struct(name) => {
                let layout = self.layout_struct(name, ref_file, ref_pos)?.layout;
                Ok(TypeLayoutInfo {
                    size: layout.size,
                    align: layout.align,
                    presence_offset: None,
                    value_offset: None,
                })
            }
            FieldType::Array { element, len } => {
                let element_info = self.type_layout_info(element, ref_file, ref_pos)?;
                let size = element_info
                    .size
                    .checked_mul(*len)
                    .ok_or_else(|| LayoutFailure {
                        file: ref_file.to_string(),
                        pos: ref_pos,
                        code: "schema.layout-overflow",
                        message: "array size overflows u32".to_string(),
                    })?;
                Ok(TypeLayoutInfo {
                    size,
                    align: element_info.align,
                    presence_offset: None,
                    value_offset: None,
                })
            }
            FieldType::Optional { inner } => {
                let inner_info = self.type_layout_info(inner, ref_file, ref_pos)?;
                let align = inner_info.align.max(1);
                let value_offset = align_up(1, align).ok_or_else(|| LayoutFailure {
                    file: ref_file.to_string(),
                    pos: ref_pos,
                    code: "schema.layout-overflow",
                    message: "optional layout overflows".to_string(),
                })?;
                let total =
                    align_up(value_offset + inner_info.size as u64, align).ok_or_else(|| {
                        LayoutFailure {
                            file: ref_file.to_string(),
                            pos: ref_pos,
                            code: "schema.layout-overflow",
                            message: "optional layout overflows".to_string(),
                        }
                    })?;
                let size = u32::try_from(total).map_err(|_| LayoutFailure {
                    file: ref_file.to_string(),
                    pos: ref_pos,
                    code: "schema.layout-overflow",
                    message: "optional size overflows u32".to_string(),
                })?;
                Ok(TypeLayoutInfo {
                    size,
                    align,
                    presence_offset: Some(0),
                    value_offset: Some(value_offset as u32),
                })
            }
        }
    }
}

fn align_up(value: u64, align: u32) -> Option<u64> {
    debug_assert!(align.is_power_of_two());
    let align = align as u64;
    value.checked_add(align - 1).map(|v| v & !(align - 1))
}

fn layout_field_list(
    fields: &[ResolvedField],
    ctx: &mut LayoutCtx<'_>,
) -> Result<StructLayoutResult, LayoutFailure> {
    let mut offset: u64 = 0;
    let mut max_align: u32 = 1;
    let mut compiled = Vec::with_capacity(fields.len());
    for field in fields {
        let info = ctx.type_layout_info(&field.ty, &field.file, field.pos)?;
        let align = info.align.max(1);
        let field_offset = align_up(offset, align).ok_or_else(|| LayoutFailure {
            file: field.file.clone(),
            pos: field.pos,
            code: "schema.layout-overflow",
            message: format!("layout of field '{}' overflows", field.name),
        })?;
        let end = field_offset + info.size as u64;
        if end > u32::MAX as u64 {
            return Err(LayoutFailure {
                file: field.file.clone(),
                pos: field.pos,
                code: "schema.layout-overflow",
                message: format!("layout of field '{}' overflows u32", field.name),
            });
        }
        let presence_offset = info
            .presence_offset
            .map(|value| (field_offset + value as u64) as u32);
        let value_offset = info
            .value_offset
            .map(|value| (field_offset + value as u64) as u32);
        compiled.push(CompiledField {
            name: field.name.clone(),
            ty: field.ty.clone(),
            type_name: field.type_name.clone(),
            constraints: field.constraints.clone(),
            layout: FieldLayout {
                name: field.name.clone(),
                type_name: field.type_name.clone(),
                offset: field_offset as u32,
                size: info.size,
                align: info.align,
                presence_offset,
                value_offset,
            },
        });
        offset = end;
        max_align = max_align.max(align);
    }
    let total = align_up(offset, max_align).ok_or_else(|| LayoutFailure {
        file: fields.first().map_or_else(String::new, |f| f.file.clone()),
        pos: Pos { line: 1, column: 1 },
        code: "schema.layout-overflow",
        message: "type size overflows".to_string(),
    })?;
    let size = u32::try_from(total).map_err(|_| LayoutFailure {
        file: fields.first().map_or_else(String::new, |f| f.file.clone()),
        pos: Pos { line: 1, column: 1 },
        code: "schema.layout-overflow",
        message: "type size overflows u32".to_string(),
    })?;
    let layout_hash = compute_layout_hash(&compiled, size, max_align);
    Ok(StructLayoutResult {
        layout: TypeLayout {
            size,
            align: max_align,
        },
        fields: compiled,
        layout_hash,
    })
}

fn compute_layout_hash(fields: &[CompiledField], size: u32, align: u32) -> String {
    let mut text = String::new();
    for field in fields {
        text.push_str(&format!(
            "{}:{}@{}:{}:{}:{:?}:{:?};",
            field.name,
            field.type_name,
            field.layout.offset,
            field.layout.size,
            field.layout.align,
            field.layout.presence_offset,
            field.layout.value_offset
        ));
    }
    text.push_str(&format!("|{size}:{align}"));
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

struct TypeExprParsed {
    base: String,
    arrays: Vec<u32>,
}

fn parse_type_expr(text: &str) -> Result<TypeExprParsed, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("empty type name".to_string());
    }
    let split = text.find('[').unwrap_or(text.len());
    let base = text[..split].trim();
    let suffix = text[split..].trim();
    if base.is_empty() {
        return Err(format!("invalid type expression '{text}'"));
    }
    let base_valid = if let Some(kind) = base.strip_prefix("asset:") {
        parse::is_ident(kind)
    } else if base.contains('.') {
        parse::is_module_id(base)
    } else {
        parse::is_ident(base)
    };
    if !base_valid {
        return Err(format!("invalid type name '{base}'"));
    }
    let mut arrays = Vec::new();
    let mut rest = suffix;
    while !rest.is_empty() {
        if !rest.starts_with('[') {
            return Err(format!("invalid array suffix in type expression '{text}'"));
        }
        let Some(close) = rest.find(']') else {
            return Err(format!(
                "unterminated array suffix in type expression '{text}'"
            ));
        };
        let number = &rest[1..close];
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid array length '{number}'"));
        }
        let len: u32 = number
            .parse()
            .map_err(|_| format!("array length '{number}' is out of range"))?;
        if len == 0 {
            return Err("array length must be at least 1".to_string());
        }
        arrays.push(len);
        rest = rest[close + 1..].trim();
    }
    Ok(TypeExprParsed {
        base: base.to_string(),
        arrays,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum NumericValue {
    Int(i128),
    Float(f64),
}

fn numeric_from_text(bt: &BuiltinType, text: &str) -> Result<(String, NumericValue), String> {
    let text = text.trim();
    match bt {
        BuiltinType::F32 => {
            let value: f32 = text
                .parse()
                .map_err(|_| format!("invalid f32 value '{text}'"))?;
            if !value.is_finite() {
                return Err(format!("f32 value must be finite: '{text}'"));
            }
            Ok((format!("{value:?}"), NumericValue::Float(value as f64)))
        }
        BuiltinType::F64 => {
            let value: f64 = text
                .parse()
                .map_err(|_| format!("invalid f64 value '{text}'"))?;
            if !value.is_finite() {
                return Err(format!("f64 value must be finite: '{text}'"));
            }
            Ok((format!("{value:?}"), NumericValue::Float(value)))
        }
        _ if bt.is_integer() => {
            let value: i128 = text
                .parse()
                .map_err(|_| format!("invalid integer value '{text}'"))?;
            let (min, max) = bt.integer_range().expect("integer builtin");
            if value < min || value > max {
                return Err(format!(
                    "value {value} is out of range for {}",
                    bt.canonical()
                ));
            }
            Ok((value.to_string(), NumericValue::Int(value)))
        }
        _ => Err(format!("'{}' is not numeric", bt.canonical())),
    }
}

fn compare_numeric(a: NumericValue, b: NumericValue) -> Ordering {
    match (a, b) {
        (NumericValue::Int(x), NumericValue::Int(y)) => x.cmp(&y),
        (NumericValue::Float(x), NumericValue::Float(y)) => {
            x.partial_cmp(&y).unwrap_or(Ordering::Equal)
        }
        (NumericValue::Int(x), NumericValue::Float(y)) => {
            (x as f64).partial_cmp(&y).unwrap_or(Ordering::Equal)
        }
        (NumericValue::Float(x), NumericValue::Int(y)) => {
            x.partial_cmp(&(y as f64)).unwrap_or(Ordering::Equal)
        }
    }
}

fn parse_default_value(
    ty: &FieldType,
    value: &str,
    enums: &BTreeMap<String, EnumType>,
    bitmasks: &BTreeMap<String, BitmaskType>,
) -> Result<String, String> {
    match ty {
        FieldType::Builtin(BuiltinType::Bool) => match value.trim() {
            "true" => Ok("true".to_string()),
            "false" => Ok("false".to_string()),
            other => Err(format!("invalid bool value '{other}'")),
        },
        FieldType::Builtin(bt) if bt.is_numeric_scalar() => {
            let (canonical, _) = numeric_from_text(bt, value)?;
            Ok(canonical)
        }
        FieldType::Enum(name) => {
            let Some(enum_ty) = enums.get(name) else {
                return Err(format!("unknown enum type '{name}'"));
            };
            let token = value.trim();
            if token.is_empty() || token.split_whitespace().count() != 1 {
                return Err(format!(
                    "enum default must be a single value name, found '{value}'"
                ));
            }
            match enum_ty.values.iter().find(|v| v.name == token) {
                Some(found) => Ok(found.value.to_string()),
                None => Err(format!("unknown value '{token}' for enum '{name}'")),
            }
        }
        FieldType::Bitmask(name) => {
            let Some(bitmask) = bitmasks.get(name) else {
                return Err(format!("unknown bitmask type '{name}'"));
            };
            let mut raw: u64 = 0;
            let mut any = false;
            for token in value.split_whitespace() {
                any = true;
                match bitmask.values.iter().find(|v| v.name == token) {
                    Some(found) => raw |= found.raw,
                    None => {
                        return Err(format!("unknown value '{token}' for bitmask '{name}'"));
                    }
                }
            }
            if !any {
                return Err(format!("bitmask default '{value}' is empty"));
            }
            Ok(raw.to_string())
        }
        _ => Err(format!(
            "type '{}' does not support default values",
            ty.canonical()
        )),
    }
}

fn validate_constraints(
    file: &str,
    raw: &RawField,
    ty: &FieldType,
    enums: &BTreeMap<String, EnumType>,
    bitmasks: &BTreeMap<String, BitmaskType>,
    diags: &mut DiagnosticBag,
) -> FieldConstraints {
    if matches!(ty, FieldType::Optional { .. }) {
        if raw.min.is_some() || raw.max.is_some() || raw.default.is_some() {
            diags.error(
                file,
                raw.pos.line,
                raw.pos.column,
                "schema.invalid-constraint",
                "optional fields cannot declare min, max, or default",
            );
        }
        return FieldConstraints::default();
    }
    let mut constraints = FieldConstraints::default();
    match ty {
        FieldType::Builtin(bt) if bt.is_numeric_scalar() => {
            let mut min_value = None;
            let mut max_value = None;
            if let Some(text) = &raw.min {
                match numeric_from_text(bt, text) {
                    Ok((canonical, value)) => {
                        constraints.min = Some(canonical);
                        min_value = Some(value);
                    }
                    Err(message) => diags.error(
                        file,
                        raw.pos.line,
                        raw.pos.column,
                        "schema.invalid-value",
                        format!("invalid min value: {message}"),
                    ),
                }
            }
            if let Some(text) = &raw.max {
                match numeric_from_text(bt, text) {
                    Ok((canonical, value)) => {
                        constraints.max = Some(canonical);
                        max_value = Some(value);
                    }
                    Err(message) => diags.error(
                        file,
                        raw.pos.line,
                        raw.pos.column,
                        "schema.invalid-value",
                        format!("invalid max value: {message}"),
                    ),
                }
            }
            if let (Some(min), Some(max)) = (min_value, max_value)
                && compare_numeric(min, max) == Ordering::Greater
            {
                diags.error(
                    file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.invalid-constraint",
                    "min value is greater than max value",
                );
            }
            if let Some(text) = &raw.default {
                match numeric_from_text(bt, text) {
                    Ok((canonical, value)) => {
                        let below_min = min_value
                            .is_some_and(|min| compare_numeric(value, min) == Ordering::Less);
                        let above_max = max_value
                            .is_some_and(|max| compare_numeric(value, max) == Ordering::Greater);
                        if below_min || above_max {
                            diags.error(
                                file,
                                raw.pos.line,
                                raw.pos.column,
                                "schema.invalid-constraint",
                                format!("default value {canonical} violates min/max constraints"),
                            );
                        }
                        constraints.default = Some(canonical);
                    }
                    Err(message) => diags.error(
                        file,
                        raw.pos.line,
                        raw.pos.column,
                        "schema.invalid-value",
                        format!("invalid default value: {message}"),
                    ),
                }
            }
        }
        FieldType::Builtin(BuiltinType::Bool) => {
            if raw.min.is_some() || raw.max.is_some() {
                diags.error(
                    file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.invalid-constraint",
                    "bool fields do not support min/max",
                );
            }
            if let Some(text) = &raw.default {
                match parse_default_value(ty, text, enums, bitmasks) {
                    Ok(canonical) => constraints.default = Some(canonical),
                    Err(message) => diags.error(
                        file,
                        raw.pos.line,
                        raw.pos.column,
                        "schema.invalid-value",
                        message,
                    ),
                }
            }
        }
        FieldType::Enum(_) | FieldType::Bitmask(_) => {
            if raw.min.is_some() || raw.max.is_some() {
                diags.error(
                    file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.invalid-constraint",
                    "enum/bitmask fields do not support min/max",
                );
            }
            if let Some(text) = &raw.default {
                match parse_default_value(ty, text, enums, bitmasks) {
                    Ok(canonical) => constraints.default = Some(canonical),
                    Err(message) => diags.error(
                        file,
                        raw.pos.line,
                        raw.pos.column,
                        "schema.invalid-value",
                        message,
                    ),
                }
            }
        }
        _ => {
            if raw.min.is_some() || raw.max.is_some() || raw.default.is_some() {
                diags.error(
                    file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.invalid-constraint",
                    format!(
                        "type '{}' does not support min, max, or default",
                        ty.canonical()
                    ),
                );
            }
        }
    }
    constraints
}

fn resolve_base_type(
    file: &str,
    pos: Pos,
    base: &str,
    module: &str,
    imports: &BTreeSet<String>,
    symbols: &BTreeMap<String, BTreeMap<String, Symbol>>,
    diags: &mut DiagnosticBag,
) -> Option<FieldType> {
    if let Some(kind) = base.strip_prefix("asset:") {
        if !parse::is_ident(kind) {
            diags.error(
                file,
                pos.line,
                pos.column,
                "schema.invalid-type",
                format!("invalid asset kind '{kind}'"),
            );
            return None;
        }
        return Some(FieldType::Builtin(BuiltinType::Asset(kind.to_string())));
    }
    if let Some(builtin) = BuiltinType::from_keyword(base) {
        return Some(FieldType::Builtin(builtin));
    }
    let (target_module, type_name) = if let Some((mod_name, name)) = base.rsplit_once('.') {
        if mod_name == module {
            (module, name)
        } else if imports.contains(mod_name) {
            (mod_name, name)
        } else {
            diags.error(
                file,
                pos.line,
                pos.column,
                "schema.missing-import",
                format!("module '{mod_name}' is referenced but not imported"),
            );
            return None;
        }
    } else {
        (module, base)
    };
    let Some(namespace) = symbols.get(target_module) else {
        diags.error(
            file,
            pos.line,
            pos.column,
            "schema.unknown-module",
            format!("unknown module '{target_module}'"),
        );
        return None;
    };
    let Some(symbol) = namespace.get(type_name) else {
        diags.error(
            file,
            pos.line,
            pos.column,
            "schema.unknown-type",
            format!("unknown type '{base}'"),
        );
        return None;
    };
    match symbol.kind {
        SymbolKind::Enum => Some(FieldType::Enum(symbol.qualified.clone())),
        SymbolKind::Bitmask => Some(FieldType::Bitmask(symbol.qualified.clone())),
        SymbolKind::Struct => Some(FieldType::Struct(symbol.qualified.clone())),
        SymbolKind::Component | SymbolKind::Node => {
            diags.error(
                file,
                pos.line,
                pos.column,
                "schema.invalid-type",
                format!("'{}' cannot be used as a field type", base),
            );
            None
        }
    }
}

fn resolve_field_type(
    file: &str,
    pos: Pos,
    type_text: &str,
    module: &str,
    imports: &BTreeSet<String>,
    symbols: &BTreeMap<String, BTreeMap<String, Symbol>>,
    diags: &mut DiagnosticBag,
) -> Option<FieldType> {
    let parsed = match parse_type_expr(type_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            diags.error(file, pos.line, pos.column, "schema.invalid-type", message);
            return None;
        }
    };
    let base = resolve_base_type(file, pos, &parsed.base, module, imports, symbols, diags)?;
    let mut ty = base;
    for len in parsed.arrays.iter().rev() {
        ty = FieldType::Array {
            element: Box::new(ty),
            len: *len,
        };
    }
    Some(ty)
}

struct FieldResolver<'a> {
    file: &'a str,
    module: &'a str,
    imports: &'a BTreeSet<String>,
    symbols: &'a BTreeMap<String, BTreeMap<String, Symbol>>,
    enums: &'a BTreeMap<String, EnumType>,
    bitmasks: &'a BTreeMap<String, BitmaskType>,
    diags: &'a mut DiagnosticBag,
}

impl FieldResolver<'_> {
    fn resolve_fields(
        &mut self,
        raw_fields: &[RawField],
        context_name: &str,
    ) -> Vec<ResolvedField> {
        let mut fields = Vec::new();
        let mut seen = BTreeSet::new();
        for raw in raw_fields {
            if !seen.insert(raw.name.clone()) {
                self.diags.error(
                    self.file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.duplicate-field",
                    format!("duplicate field '{}' in '{context_name}'", raw.name),
                );
                continue;
            }
            let Some(base_ty) = resolve_field_type(
                self.file,
                raw.pos,
                &raw.type_text,
                self.module,
                self.imports,
                self.symbols,
                self.diags,
            ) else {
                continue;
            };
            let ty = if raw.optional {
                FieldType::Optional {
                    inner: Box::new(base_ty),
                }
            } else {
                base_ty
            };
            let constraints =
                validate_constraints(self.file, raw, &ty, self.enums, self.bitmasks, self.diags);
            let type_name = ty.canonical();
            fields.push(ResolvedField {
                name: raw.name.clone(),
                ty,
                type_name,
                constraints,
                pos: raw.pos,
                file: self.file.to_string(),
            });
        }
        fields
    }
}

fn validate_migrations(
    file: &str,
    pos: Pos,
    version: u32,
    raw: &[parse::RawMigration],
    diags: &mut DiagnosticBag,
) -> Vec<Migration> {
    let mut migrations = Vec::new();
    let mut seen = BTreeSet::new();
    for migration in raw {
        if migration.from < 1 || migration.from >= migration.to {
            diags.error(
                file,
                migration.pos.line,
                migration.pos.column,
                "schema.invalid-migration",
                format!(
                    "migration edge {} -> {} is invalid (requires 1 <= from < to)",
                    migration.from, migration.to
                ),
            );
            continue;
        }
        if migration.to > version {
            diags.error(
                file,
                migration.pos.line,
                migration.pos.column,
                "schema.invalid-migration",
                format!(
                    "migration target {} exceeds current version {version}",
                    migration.to
                ),
            );
            continue;
        }
        if !seen.insert((migration.from, migration.to)) {
            diags.error(
                file,
                migration.pos.line,
                migration.pos.column,
                "schema.invalid-migration",
                format!(
                    "duplicate migration edge {} -> {}",
                    migration.from, migration.to
                ),
            );
            continue;
        }
        migrations.push(Migration {
            from: migration.from,
            to: migration.to,
        });
    }
    migrations.sort();
    if version > 1 && !migration_chain_reaches(1, version, &migrations) {
        diags.error(
            file,
            pos.line,
            pos.column,
            "schema.invalid-migration",
            format!("missing migration chain from version 1 to version {version}"),
        );
    }
    migrations
}

pub(crate) fn migration_chain_reaches(from: u32, to: u32, migrations: &[Migration]) -> bool {
    if from == to {
        return true;
    }
    let mut stack = vec![from];
    let mut visited = BTreeSet::new();
    while let Some(current) = stack.pop() {
        if !visited.insert(current) {
            continue;
        }
        for migration in migrations {
            if migration.from == current {
                if migration.to == to {
                    return true;
                }
                stack.push(migration.to);
            }
        }
    }
    false
}

fn validate_migration_subset(
    old: &[Migration],
    current: &[Migration],
    file: &str,
    pos: Pos,
    diags: &mut DiagnosticBag,
) {
    for old_edge in old {
        if !current.contains(old_edge) {
            diags.error(
                file,
                pos.line,
                pos.column,
                "schema.invalid-migration",
                format!(
                    "previously declared migration {} -> {} must be retained",
                    old_edge.from, old_edge.to
                ),
            );
        }
    }
}

struct Compiler {
    diags: DiagnosticBag,
    raws: Vec<RawModule>,
    imports: BTreeMap<String, BTreeSet<String>>,
    symbols: BTreeMap<String, BTreeMap<String, Symbol>>,
    enums: BTreeMap<String, EnumType>,
    bitmasks: BTreeMap<String, BitmaskType>,
    module_enums: BTreeMap<String, Vec<EnumType>>,
    module_bitmasks: BTreeMap<String, Vec<BitmaskType>>,
    module_structs: BTreeMap<String, Vec<StructType>>,
    module_components: BTreeMap<String, Vec<ComponentType>>,
    module_nodes: BTreeMap<String, Vec<NodeType>>,
    struct_defs: BTreeMap<String, StructDef>,
    components_by_name: BTreeMap<String, ComponentType>,
}

impl Compiler {
    fn new() -> Self {
        Self {
            diags: DiagnosticBag::new(),
            raws: Vec::new(),
            imports: BTreeMap::new(),
            symbols: BTreeMap::new(),
            enums: BTreeMap::new(),
            bitmasks: BTreeMap::new(),
            module_enums: BTreeMap::new(),
            module_bitmasks: BTreeMap::new(),
            module_structs: BTreeMap::new(),
            module_components: BTreeMap::new(),
            module_nodes: BTreeMap::new(),
            struct_defs: BTreeMap::new(),
            components_by_name: BTreeMap::new(),
        }
    }

    fn parse_sources(&mut self, sources: &[SourceFile]) {
        let mut seen_modules: BTreeMap<String, (String, Pos)> = BTreeMap::new();
        for source in sources {
            let Some(root) =
                crate::xml::parse_document(&source.name, &source.text, &mut self.diags)
            else {
                continue;
            };
            let Some(raw) = parse::parse_module(&source.name, &root, &mut self.diags) else {
                continue;
            };
            if let Some((other_file, _)) = seen_modules.get(&raw.name) {
                self.diags.error(
                    &raw.file,
                    raw.pos.line,
                    raw.pos.column,
                    "schema.duplicate-module",
                    format!(
                        "module '{}' is already declared in '{other_file}'",
                        raw.name
                    ),
                );
                continue;
            }
            seen_modules.insert(raw.name.clone(), (raw.file.clone(), raw.pos));
            self.raws.push(raw);
        }
    }

    fn validate_imports(&mut self) {
        let raws = self.raws.clone();
        let module_index: BTreeMap<&str, &RawModule> =
            raws.iter().map(|raw| (raw.name.as_str(), raw)).collect();
        for raw in &raws {
            let mut imported = BTreeSet::new();
            let mut seen_decl = BTreeSet::new();
            for import in &raw.imports {
                if import.module == raw.name {
                    self.diags.error(
                        &raw.file,
                        import.pos.line,
                        import.pos.column,
                        "schema.self-import",
                        format!("module '{}' cannot import itself", raw.name),
                    );
                    continue;
                }
                if !seen_decl.insert(import.module.clone()) {
                    self.diags.error(
                        &raw.file,
                        import.pos.line,
                        import.pos.column,
                        "schema.duplicate-import",
                        format!("module '{}' is imported more than once", import.module),
                    );
                    continue;
                }
                match module_index.get(import.module.as_str()) {
                    None => self.diags.error(
                        &raw.file,
                        import.pos.line,
                        import.pos.column,
                        "schema.unknown-module",
                        format!(
                            "imported module '{}' is not in the compilation set",
                            import.module
                        ),
                    ),
                    Some(target) => {
                        if target.version != import.version {
                            self.diags.error(
                                &raw.file,
                                import.pos.line,
                                import.pos.column,
                                "schema.import-version",
                                format!(
                                    "module '{}' version {} does not match requested version {}",
                                    import.module, target.version, import.version
                                ),
                            );
                        }
                        imported.insert(import.module.clone());
                    }
                }
            }
            self.imports.insert(raw.name.clone(), imported);
        }
    }

    fn build_symbols(&mut self) {
        let raws = self.raws.clone();
        let mut id_owner: BTreeMap<u64, String> = BTreeMap::new();
        for raw in &raws {
            let mut namespace: BTreeMap<String, Symbol> = BTreeMap::new();
            let mut decls: Vec<(String, SymbolKind, Pos)> = Vec::new();
            for decl in &raw.enums {
                decls.push((decl.name.clone(), SymbolKind::Enum, decl.pos));
            }
            for decl in &raw.bitmasks {
                decls.push((decl.name.clone(), SymbolKind::Bitmask, decl.pos));
            }
            for decl in &raw.structs {
                decls.push((decl.name.clone(), SymbolKind::Struct, decl.pos));
            }
            for decl in &raw.components {
                decls.push((decl.name.clone(), SymbolKind::Component, decl.pos));
            }
            for decl in &raw.nodes {
                decls.push((decl.name.clone(), SymbolKind::Node, decl.pos));
            }
            for (name, kind, pos) in decls {
                if namespace.contains_key(&name) {
                    self.diags.error(
                        &raw.file,
                        pos.line,
                        pos.column,
                        "schema.duplicate-name",
                        format!("duplicate declaration '{name}' in module '{}'", raw.name),
                    );
                    continue;
                }
                let qualified = format!("{}.{}", raw.name, name);
                let type_id = stable_type_id(&qualified);
                if let Some(existing) = id_owner.get(&type_id)
                    && existing != &qualified
                {
                    self.diags.error(
                        &raw.file,
                        pos.line,
                        pos.column,
                        "schema.id-collision",
                        format!(
                            "stable type id 0x{type_id:016x} collides between '{existing}' and '{qualified}'"
                        ),
                    );
                } else {
                    id_owner.insert(type_id, qualified.clone());
                }
                namespace.insert(name, Symbol { kind, qualified });
            }
            self.symbols.insert(raw.name.clone(), namespace);
        }
    }

    fn compile_enums_bitmasks(&mut self) {
        let raws = self.raws.clone();
        for raw in &raws {
            let mut compiled_enums = Vec::new();
            for decl in &raw.enums {
                if let Some(enum_ty) = compile_enum(raw, decl, &mut self.diags) {
                    self.enums
                        .insert(enum_ty.qualified_name.clone(), enum_ty.clone());
                    compiled_enums.push(enum_ty);
                }
            }
            self.module_enums.insert(raw.name.clone(), compiled_enums);

            let mut compiled_bitmasks = Vec::new();
            for decl in &raw.bitmasks {
                if let Some(bitmask) = compile_bitmask(raw, decl, &mut self.diags) {
                    self.bitmasks
                        .insert(bitmask.qualified_name.clone(), bitmask.clone());
                    compiled_bitmasks.push(bitmask);
                }
            }
            self.module_bitmasks
                .insert(raw.name.clone(), compiled_bitmasks);
        }
    }

    fn resolve_structs_components(&mut self) {
        let raws = self.raws.clone();
        let enums = self.enums.clone();
        let bitmasks = self.bitmasks.clone();
        let symbols = self.symbols.clone();
        let imports_all = self.imports.clone();

        // Resolve struct fields first.
        let mut pending_components: BTreeMap<String, Vec<(RawComponent, Vec<ResolvedField>)>> =
            BTreeMap::new();
        for raw in &raws {
            let imports = imports_all.get(&raw.name).cloned().unwrap_or_default();
            for decl in &raw.structs {
                let fields = FieldResolver {
                    file: &raw.file,
                    module: &raw.name,
                    imports: &imports,
                    symbols: &symbols,
                    enums: &enums,
                    bitmasks: &bitmasks,
                    diags: &mut self.diags,
                }
                .resolve_fields(&decl.fields, &decl.name);
                let qualified = format!("{}.{}", raw.name, decl.name);
                self.struct_defs.insert(qualified, StructDef { fields });
            }
            let mut pending = Vec::new();
            for decl in &raw.components {
                let fields = FieldResolver {
                    file: &raw.file,
                    module: &raw.name,
                    imports: &imports,
                    symbols: &symbols,
                    enums: &enums,
                    bitmasks: &bitmasks,
                    diags: &mut self.diags,
                }
                .resolve_fields(&decl.fields, &decl.name);
                pending.push((decl.clone(), fields));
            }
            pending_components.insert(raw.name.clone(), pending);
        }

        let struct_defs_snapshot = self.struct_defs.clone();
        let mut ctx = LayoutCtx {
            struct_defs: &struct_defs_snapshot,
            enums: &enums,
            bitmasks: &bitmasks,
            cache: BTreeMap::new(),
            visiting: Vec::new(),
        };

        // Layout structs.
        for raw in &raws {
            let mut compiled_structs = Vec::new();
            for decl in &raw.structs {
                let qualified = format!("{}.{}", raw.name, decl.name);
                match ctx.layout_struct(&qualified, &raw.file, decl.pos) {
                    Ok(result) => {
                        compiled_structs.push(StructType {
                            type_id: stable_type_id(&qualified),
                            qualified_name: qualified,
                            module: raw.name.clone(),
                            name: decl.name.clone(),
                            fields: result.fields,
                            layout: result.layout,
                            layout_hash: result.layout_hash,
                        });
                    }
                    Err(failure) => self.diags.error(
                        &failure.file,
                        failure.pos.line,
                        failure.pos.column,
                        failure.code,
                        failure.message,
                    ),
                }
            }
            self.module_structs
                .insert(raw.name.clone(), compiled_structs);
        }

        // Layout components.
        for raw in &raws {
            let mut compiled_components = Vec::new();
            let mut pending_list = pending_components.remove(&raw.name).unwrap_or_default();
            for (decl, fields) in pending_list.drain(..) {
                let migrations = validate_migrations(
                    &raw.file,
                    decl.pos,
                    decl.version,
                    &decl.migrations,
                    &mut self.diags,
                );
                let qualified = format!("{}.{}", raw.name, decl.name);
                match layout_field_list(&fields, &mut ctx) {
                    Ok(result) => {
                        let component = ComponentType {
                            type_id: stable_type_id(&qualified),
                            qualified_name: qualified.clone(),
                            module: raw.name.clone(),
                            name: decl.name.clone(),
                            version: decl.version,
                            derived: decl.derived,
                            fields: result.fields,
                            layout: result.layout,
                            layout_hash: result.layout_hash,
                            migrations,
                        };
                        self.components_by_name.insert(qualified, component.clone());
                        compiled_components.push(component);
                    }
                    Err(failure) => self.diags.error(
                        &failure.file,
                        failure.pos.line,
                        failure.pos.column,
                        failure.code,
                        failure.message,
                    ),
                }
            }
            self.module_components
                .insert(raw.name.clone(), compiled_components);
        }
    }

    fn compile_nodes(&mut self) {
        let raws = self.raws.clone();
        let enums = self.enums.clone();
        let bitmasks = self.bitmasks.clone();
        let symbols = self.symbols.clone();
        let imports_all = self.imports.clone();
        let components = self.components_by_name.clone();

        for raw in &raws {
            let imports = imports_all.get(&raw.name).cloned().unwrap_or_default();
            let mut compiled_nodes = Vec::new();
            for decl in &raw.nodes {
                let migrations = validate_migrations(
                    &raw.file,
                    decl.pos,
                    decl.version,
                    &decl.migrations,
                    &mut self.diags,
                );
                let mut fields = Vec::new();
                let mut field_names = BTreeSet::new();
                for field in &decl.fields {
                    if !field_names.insert(field.name.clone()) {
                        self.diags.error(
                            &raw.file,
                            field.pos.line,
                            field.pos.column,
                            "schema.duplicate-field",
                            format!("duplicate node field '{}'", field.name),
                        );
                        continue;
                    }
                    let type_text = field.type_text.trim();
                    if !(parse::is_ident(type_text)
                        || BuiltinType::from_keyword(type_text).is_some())
                    {
                        self.diags.error(
                            &raw.file,
                            field.pos.line,
                            field.pos.column,
                            "schema.invalid-type",
                            format!("invalid node authoring field type '{}'", field.type_text),
                        );
                        continue;
                    }
                    fields.push(NodeField {
                        name: field.name.clone(),
                        type_name: type_text.to_string(),
                    });
                }

                let mut uses = Vec::new();
                let mut used_components = BTreeSet::new();
                for usage in &decl.uses {
                    let Some((component_name, component)) =
                        self.resolve_node_component(raw, usage, &imports, &symbols, &components)
                    else {
                        continue;
                    };
                    if !used_components.insert(component_name.clone()) {
                        self.diags.error(
                            &raw.file,
                            usage.pos.line,
                            usage.pos.column,
                            "schema.duplicate-use",
                            format!("component '{component_name}' is used more than once"),
                        );
                        continue;
                    }
                    let mut expose = Vec::new();
                    let mut exposed_set = BTreeSet::new();
                    for name in &usage.expose {
                        if !parse::is_ident(name) {
                            self.diags.error(
                                &raw.file,
                                usage.pos.line,
                                usage.pos.column,
                                "schema.invalid-name",
                                format!("invalid exposed field name '{name}'"),
                            );
                            continue;
                        }
                        if !exposed_set.insert(name.clone()) {
                            self.diags.error(
                                &raw.file,
                                usage.pos.line,
                                usage.pos.column,
                                "schema.duplicate-expose",
                                format!("field '{name}' is exposed more than once"),
                            );
                            continue;
                        }
                        if !component.fields.iter().any(|f| &f.name == name) {
                            self.diags.error(
                                &raw.file,
                                usage.pos.line,
                                usage.pos.column,
                                "schema.unknown-field",
                                format!("component '{component_name}' has no field '{name}'"),
                            );
                            continue;
                        }
                        expose.push(name.clone());
                    }
                    let mut overrides = Vec::new();
                    let mut override_names = BTreeSet::new();
                    for (name, value, pos) in &usage.overrides {
                        if !exposed_set.contains(name) {
                            self.diags.error(
                                &raw.file,
                                pos.line,
                                pos.column,
                                "schema.invalid-override",
                                format!(
                                    "override '{name}' must reference an exposed field of '{component_name}'"
                                ),
                            );
                            continue;
                        }
                        if !override_names.insert(name.clone()) {
                            self.diags.error(
                                &raw.file,
                                pos.line,
                                pos.column,
                                "schema.invalid-override",
                                format!("duplicate override for field '{name}'"),
                            );
                            continue;
                        }
                        let Some(field) = component.fields.iter().find(|f| f.name == *name) else {
                            continue;
                        };
                        match parse_default_value(&field.ty, value, &enums, &bitmasks) {
                            Ok(canonical) => {
                                if let Err(message) = check_value_constraints(
                                    &field.ty,
                                    &canonical,
                                    &field.constraints,
                                ) {
                                    self.diags.error(
                                        &raw.file,
                                        pos.line,
                                        pos.column,
                                        "schema.invalid-override",
                                        message,
                                    );
                                    continue;
                                }
                                overrides.push(NodeOverride {
                                    field: name.clone(),
                                    value: canonical,
                                });
                            }
                            Err(message) => self.diags.error(
                                &raw.file,
                                pos.line,
                                pos.column,
                                "schema.invalid-override",
                                message,
                            ),
                        }
                    }
                    uses.push(NodeUse {
                        component: component_name,
                        expose,
                        overrides,
                    });
                }

                let qualified = format!("{}.{}", raw.name, decl.name);
                compiled_nodes.push(NodeType {
                    type_id: stable_type_id(&qualified),
                    qualified_name: qualified,
                    module: raw.name.clone(),
                    name: decl.name.clone(),
                    version: decl.version,
                    fields,
                    uses,
                    children_allow: decl.children_allow.clone(),
                    migrations,
                });
            }
            self.module_nodes.insert(raw.name.clone(), compiled_nodes);
        }
    }

    fn resolve_node_component(
        &mut self,
        raw: &RawModule,
        usage: &parse::RawNodeUse,
        imports: &BTreeSet<String>,
        symbols: &BTreeMap<String, BTreeMap<String, Symbol>>,
        components: &BTreeMap<String, ComponentType>,
    ) -> Option<(String, ComponentType)> {
        let (target_module, type_name) =
            if let Some((mod_name, name)) = usage.component.rsplit_once('.') {
                if mod_name == raw.name {
                    (raw.name.as_str(), name)
                } else if imports.contains(mod_name) {
                    (mod_name, name)
                } else {
                    self.diags.error(
                        &raw.file,
                        usage.pos.line,
                        usage.pos.column,
                        "schema.missing-import",
                        format!("module '{mod_name}' is referenced but not imported"),
                    );
                    return None;
                }
            } else {
                (raw.name.as_str(), usage.component.as_str())
            };
        let Some(namespace) = symbols.get(target_module) else {
            self.diags.error(
                &raw.file,
                usage.pos.line,
                usage.pos.column,
                "schema.unknown-module",
                format!("unknown module '{target_module}'"),
            );
            return None;
        };
        let Some(symbol) = namespace.get(type_name) else {
            self.diags.error(
                &raw.file,
                usage.pos.line,
                usage.pos.column,
                "schema.unknown-type",
                format!("unknown component '{}'", usage.component),
            );
            return None;
        };
        if symbol.kind != SymbolKind::Component {
            self.diags.error(
                &raw.file,
                usage.pos.line,
                usage.pos.column,
                "schema.invalid-type",
                format!("'{}' is not a component", usage.component),
            );
            return None;
        }
        let Some(component) = components.get(&symbol.qualified) else {
            self.diags.error(
                &raw.file,
                usage.pos.line,
                usage.pos.column,
                "schema.unknown-type",
                format!("component '{}' is not available", usage.component),
            );
            return None;
        };
        Some((symbol.qualified.clone(), component.clone()))
    }

    fn finish(self) -> CompiledSchema {
        let mut modules = BTreeMap::new();
        let metrics_file: BTreeMap<String, (String, u32, Vec<ImportDecl>)> = self
            .raws
            .iter()
            .map(|raw| {
                (
                    raw.name.clone(),
                    (
                        raw.file.clone(),
                        raw.version,
                        raw.imports
                            .iter()
                            .map(|imp| ImportDecl {
                                module: imp.module.clone(),
                                version: imp.version,
                            })
                            .collect(),
                    ),
                )
            })
            .collect();
        for raw in &self.raws {
            let Some((file, version, imports)) = metrics_file.get(&raw.name) else {
                continue;
            };
            modules.insert(
                raw.name.clone(),
                CompiledModule {
                    name: raw.name.clone(),
                    version: *version,
                    file: file.clone(),
                    imports: imports.clone(),
                    enums: self
                        .module_enums
                        .get(&raw.name)
                        .cloned()
                        .unwrap_or_default(),
                    bitmasks: self
                        .module_bitmasks
                        .get(&raw.name)
                        .cloned()
                        .unwrap_or_default(),
                    structs: self
                        .module_structs
                        .get(&raw.name)
                        .cloned()
                        .unwrap_or_default(),
                    components: self
                        .module_components
                        .get(&raw.name)
                        .cloned()
                        .unwrap_or_default(),
                    nodes: self
                        .module_nodes
                        .get(&raw.name)
                        .cloned()
                        .unwrap_or_default(),
                },
            );
        }
        CompiledSchema {
            modules,
            diagnostics: self.diags.into_sorted_vec(),
        }
    }
}

fn check_value_constraints(
    ty: &FieldType,
    canonical: &str,
    constraints: &FieldConstraints,
) -> Result<(), String> {
    if let FieldType::Builtin(bt) = ty
        && bt.is_numeric_scalar()
    {
        let (_, value) = numeric_from_text(bt, canonical)?;
        if let Some(min) = &constraints.min {
            let (_, min_value) = numeric_from_text(bt, min)?;
            if compare_numeric(value, min_value) == Ordering::Less {
                return Err(format!("value {canonical} is below min {min}"));
            }
        }
        if let Some(max) = &constraints.max {
            let (_, max_value) = numeric_from_text(bt, max)?;
            if compare_numeric(value, max_value) == Ordering::Greater {
                return Err(format!("value {canonical} is above max {max}"));
            }
        }
    }
    Ok(())
}

fn compile_enum(raw: &RawModule, decl: &RawEnum, diags: &mut DiagnosticBag) -> Option<EnumType> {
    let Some(width) = BuiltinType::from_keyword(&decl.width) else {
        diags.error(
            &raw.file,
            decl.pos.line,
            decl.pos.column,
            "schema.invalid-width",
            format!("enum width '{}' is not an integer type", decl.width),
        );
        return None;
    };
    if !width.is_integer() {
        diags.error(
            &raw.file,
            decl.pos.line,
            decl.pos.column,
            "schema.invalid-width",
            format!("enum width '{}' is not an integer type", decl.width),
        );
        return None;
    }
    let (min, max) = width.integer_range().expect("integer width");
    let mut values = Vec::new();
    let mut next_value: i128 = 0;
    let mut names = BTreeSet::new();
    let mut raw_values = BTreeSet::new();
    for raw_value in &decl.values {
        if !names.insert(raw_value.name.clone()) {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.duplicate-value",
                format!("duplicate enum value '{}'", raw_value.name),
            );
            continue;
        }
        let value = match &raw_value.value {
            Some(text) => match text.trim().parse::<i128>() {
                Ok(parsed) => parsed,
                Err(_) => {
                    diags.error(
                        &raw.file,
                        raw_value.pos.line,
                        raw_value.pos.column,
                        "schema.invalid-value",
                        format!("invalid enum value '{}'", text),
                    );
                    continue;
                }
            },
            None => next_value,
        };
        if value < min || value > max {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.invalid-value",
                format!(
                    "enum value {} is out of range for {}",
                    value,
                    width.canonical()
                ),
            );
            continue;
        }
        if !raw_values.insert(value) {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.duplicate-value",
                format!("duplicate enum numeric value {value}"),
            );
            continue;
        }
        next_value = value.saturating_add(1);
        values.push(EnumValue {
            name: raw_value.name.clone(),
            value,
        });
    }
    let qualified = format!("{}.{}", raw.name, decl.name);
    Some(EnumType {
        type_id: stable_type_id(&qualified),
        qualified_name: qualified,
        module: raw.name.clone(),
        name: decl.name.clone(),
        width,
        values,
    })
}

fn compile_bitmask(
    raw: &RawModule,
    decl: &RawBitmask,
    diags: &mut DiagnosticBag,
) -> Option<BitmaskType> {
    let Some(width) = BuiltinType::from_keyword(&decl.width) else {
        diags.error(
            &raw.file,
            decl.pos.line,
            decl.pos.column,
            "schema.invalid-width",
            format!(
                "bitmask width '{}' is not an unsigned integer type",
                decl.width
            ),
        );
        return None;
    };
    if !width.is_unsigned_integer() {
        diags.error(
            &raw.file,
            decl.pos.line,
            decl.pos.column,
            "schema.invalid-width",
            format!(
                "bitmask width '{}' is not an unsigned integer type",
                decl.width
            ),
        );
        return None;
    }
    let bits = width.bit_width().expect("integer width");
    let mut values = Vec::new();
    let mut next_bit: u32 = 0;
    let mut names = BTreeSet::new();
    let mut bits_used = BTreeSet::new();
    for raw_value in &decl.values {
        if !names.insert(raw_value.name.clone()) {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.duplicate-value",
                format!("duplicate bitmask value '{}'", raw_value.name),
            );
            continue;
        }
        let bit = match &raw_value.bit {
            Some(text) => match text.trim().parse::<u32>() {
                Ok(parsed) => parsed,
                Err(_) => {
                    diags.error(
                        &raw.file,
                        raw_value.pos.line,
                        raw_value.pos.column,
                        "schema.invalid-value",
                        format!("invalid bitmask bit '{}'", text),
                    );
                    continue;
                }
            },
            None => next_bit,
        };
        if bit >= bits {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.invalid-value",
                format!("bit {bit} is out of range for {}", width.canonical()),
            );
            continue;
        }
        if !bits_used.insert(bit) {
            diags.error(
                &raw.file,
                raw_value.pos.line,
                raw_value.pos.column,
                "schema.duplicate-value",
                format!("duplicate bitmask bit {bit}"),
            );
            continue;
        }
        next_bit = bit.saturating_add(1);
        values.push(BitmaskValue {
            name: raw_value.name.clone(),
            bit,
            raw: 1u64 << bit,
        });
    }
    let qualified = format!("{}.{}", raw.name, decl.name);
    Some(BitmaskType {
        type_id: stable_type_id(&qualified),
        qualified_name: qualified,
        module: raw.name.clone(),
        name: decl.name.clone(),
        width,
        values,
    })
}

/// Compile a set of schema sources into modules and diagnostics.
pub fn compile(sources: &[SourceFile]) -> CompiledSchema {
    let mut compiler = Compiler::new();
    compiler.parse_sources(sources);
    compiler.validate_imports();
    compiler.build_symbols();
    compiler.compile_enums_bitmasks();
    compiler.resolve_structs_components();
    compiler.compile_nodes();
    compiler.finish()
}

pub(crate) fn validate_migration_chain(
    old_versions: &[u32],
    current: u32,
    migrations: &[Migration],
    file: &str,
    pos: Pos,
    diags: &mut DiagnosticBag,
) {
    for &old in old_versions {
        if old < current && !migration_chain_reaches(old, current, migrations) {
            diags.error(
                file,
                pos.line,
                pos.column,
                "schema.invalid-migration",
                format!("missing migration path from version {old} to version {current}"),
            );
        }
    }
}

pub(crate) fn check_old_migrations_retained(
    old: &[Migration],
    current: &[Migration],
    file: &str,
    pos: Pos,
    diags: &mut DiagnosticBag,
) {
    validate_migration_subset(old, current, file, pos, diags);
}
