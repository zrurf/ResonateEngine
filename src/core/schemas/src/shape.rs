//! Canonical JSON shapes used by lockfiles and metadata

use serde_json::{Value, json};

use crate::types::{CompiledField, ComponentType, NodeType};

pub(crate) fn type_id_hex(type_id: u64) -> String {
    format!("{type_id:016x}")
}

pub(crate) fn field_shape(field: &CompiledField) -> Value {
    json!({
        "name": field.name,
        "type": field.type_name,
        "optional": matches!(field.ty, crate::types::FieldType::Optional { .. }),
        "min": field.constraints.min,
        "max": field.constraints.max,
        "default": field.constraints.default,
        "offset": field.layout.offset,
        "size": field.layout.size,
        "align": field.layout.align,
        "presence_offset": field.layout.presence_offset,
        "value_offset": field.layout.value_offset,
    })
}

pub(crate) fn component_shape(component: &ComponentType) -> Value {
    json!({
        "kind": "component",
        "type_id": type_id_hex(component.type_id),
        "version": component.version,
        "derived": component.derived,
        "layout": {
            "size": component.layout.size,
            "align": component.layout.align,
        },
        "layout_hash": component.layout_hash,
        "fields": component.fields.iter().map(field_shape).collect::<Vec<_>>(),
    })
}

pub(crate) fn node_shape(node: &NodeType) -> Value {
    json!({
        "kind": "node",
        "type_id": type_id_hex(node.type_id),
        "version": node.version,
        "fields": node.fields.iter().map(|field| json!({
            "name": field.name,
            "type": field.type_name,
        })).collect::<Vec<_>>(),
        "uses": node.uses.iter().map(|usage| json!({
            "component": usage.component,
            "expose": usage.expose,
            "overrides": usage.overrides.iter().map(|o| json!({
                "field": o.field,
                "value": o.value,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "children_allow": node.children_allow,
    })
}
