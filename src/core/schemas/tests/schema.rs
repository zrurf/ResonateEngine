use resonate_schemas::codegen::{generate_csharp, generate_metadata, generate_rust};
use resonate_schemas::lockfile::{LockFile, check_lock, parse_lock, serialize_lock, update_lock};
use resonate_schemas::{DiagnosticBag, RegistryError, SchemaRegistry, SourceFile, compile};

fn combat_source() -> String {
    r#"<schema module="game.combat" version="1">
  <import module="game.core" version="1"/>
  <enum name="HealthFlags" width="u8">
    <value name="Poisoned"/>
    <value name="Regenerating" value="4"/>
  </enum>
  <bitmask name="DamageType" width="u8">
    <value name="Fire"/>
    <value name="Ice" bit="3"/>
  </bitmask>
  <struct name="Rect">
    <field name="x" type="f32" default="0.5"/>
    <field name="w" type="f32"/>
  </struct>
  <component name="Health" version="1">
    <field name="current" type="i32" min="0" default="100"/>
    <field name="max" type="i32" min="1" default="100"/>
    <field name="flags" type="HealthFlags" default="Poisoned"/>
    <field name="rect" type="Rect"/>
    <field name="samples" type="f32[3]"/>
    <field name="target" type="entity" optional="true"/>
    <field name="parent" type="game.core.TransformRef"/>
    <field name="mask" type="DamageType" default="Fire Ice"/>
  </component>
  <node name="Panel" version="1">
    <uses component="Health" expose="current max" current="50"/>
    <field name="class" type="tokens"/>
    <children allow="ui.*"/>
  </node>
</schema>"#
        .to_string()
}

fn core_source() -> String {
    r#"<schema module="game.core" version="1">
  <struct name="TransformRef">
    <field name="x" type="f32"/>
    <field name="y" type="f32"/>
    <field name="z" type="f32"/>
  </struct>
</schema>"#
        .to_string()
}

fn compile_ok(sources: &[(&str, &str)]) -> resonate_schemas::CompiledSchema {
    let files: Vec<SourceFile> = sources
        .iter()
        .map(|(name, text)| SourceFile::new(*name, *text))
        .collect();
    let schema = compile(&files);
    assert!(
        !schema.has_errors(),
        "unexpected diagnostics: {:#?}",
        schema.diagnostics
    );
    schema
}

fn combat_schema(combat: &str) -> resonate_schemas::CompiledSchema {
    let core = core_source();
    compile_ok(&[("core.rschema", &core), ("combat.rschema", combat)])
}

fn compile_sources(sources: &[(&str, &str)]) -> resonate_schemas::CompiledSchema {
    let files: Vec<SourceFile> = sources
        .iter()
        .map(|(name, text)| SourceFile::new(*name, *text))
        .collect();
    compile(&files)
}

#[test]
fn compiles_layout_constraints_and_nodes() {
    let schema = combat_schema(&combat_source());
    let combat = schema.modules.get("game.combat").unwrap();
    let health = schema.component("game.combat.Health").unwrap();
    assert_eq!(
        health.type_id,
        resonate_schemas::stable_type_id("game.combat.Health")
    );
    assert_eq!(health.layout.size, 60);
    assert_eq!(health.layout.align, 4);
    let offsets: Vec<(&str, u32)> = health
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field.layout.offset))
        .collect();
    assert_eq!(
        offsets,
        vec![
            ("current", 0),
            ("max", 4),
            ("flags", 8),
            ("rect", 12),
            ("samples", 20),
            ("target", 32),
            ("parent", 44),
            ("mask", 56)
        ]
    );
    let target = health.fields.iter().find(|f| f.name == "target").unwrap();
    assert_eq!(target.layout.presence_offset, Some(32));
    assert_eq!(target.layout.value_offset, Some(36));
    assert_eq!(target.layout.size, 12);
    let flags = health.fields.iter().find(|f| f.name == "flags").unwrap();
    assert_eq!(flags.constraints.default.as_deref(), Some("0"));
    let mask = health.fields.iter().find(|f| f.name == "mask").unwrap();
    assert_eq!(mask.constraints.default.as_deref(), Some("9"));
    let current = health.fields.iter().find(|f| f.name == "current").unwrap();
    assert_eq!(current.constraints.min.as_deref(), Some("0"));
    assert_eq!(current.constraints.default.as_deref(), Some("100"));

    let enum_ty = &combat.enums[0];
    assert_eq!(enum_ty.values[0].value, 0);
    assert_eq!(enum_ty.values[1].value, 4);
    let bitmask = &combat.bitmasks[0];
    assert_eq!(bitmask.values[0].raw, 1);
    assert_eq!(bitmask.values[1].raw, 8);

    let node = &combat.nodes[0];
    assert_eq!(node.name, "Panel");
    assert_eq!(node.uses[0].component, "game.combat.Health");
    assert_eq!(node.uses[0].expose, vec!["current", "max"]);
    assert_eq!(node.uses[0].overrides[0].field, "current");
    assert_eq!(node.uses[0].overrides[0].value, "50");
    assert_eq!(node.fields[0].name, "class");
    assert_eq!(node.children_allow, vec!["ui.*"]);
}

#[test]
fn rejects_invalid_schemas() {
    let bad_type = compile_sources(&[(
        "bad.rschema",
        r#"<schema module="game.bad"><component name="A" version="1"><field name="x" type="Missing"/></component></schema>"#,
    )]);
    assert!(bad_type.has_errors());
    assert!(
        bad_type
            .diagnostics
            .iter()
            .any(|d| d.code == "schema.unknown-type")
    );

    let missing_import = compile_sources(&[
        ("core.rschema", &core_source()),
        (
            "bad.rschema",
            r#"<schema module="game.bad"><component name="A" version="1"><field name="x" type="game.core.TransformRef"/></component></schema>"#,
        ),
    ]);
    assert!(missing_import.has_errors());
    assert!(
        missing_import
            .diagnostics
            .iter()
            .any(|d| d.code == "schema.missing-import")
    );

    let recursive = compile_sources(&[(
        "rec.rschema",
        r#"<schema module="game.rec"><struct name="A"><field name="b" type="B"/></struct><struct name="B"><field name="a" type="A"/></struct></schema>"#,
    )]);
    assert!(recursive.has_errors());
    assert!(
        recursive
            .diagnostics
            .iter()
            .any(|d| d.code == "schema.recursive-type")
    );

    let bad_default = compile_sources(&[(
        "def.rschema",
        r#"<schema module="game.def"><component name="A" version="1"><field name="x" type="u8" max="10" default="20"/></component></schema>"#,
    )]);
    assert!(bad_default.has_errors());
    assert!(
        bad_default
            .diagnostics
            .iter()
            .any(|d| d.code == "schema.invalid-constraint")
    );

    let bad_node = compile_sources(&[(
        "node.rschema",
        r#"<schema module="game.node"><component name="A" version="1"><field name="x" type="i32"/></component><node name="N" version="1"><uses component="A" expose="missing"/></node></schema>"#,
    )]);
    assert!(bad_node.has_errors());
    assert!(
        bad_node
            .diagnostics
            .iter()
            .any(|d| d.code == "schema.unknown-field")
    );

    let bad_xml = compile_sources(&[(
        "xml.rschema",
        "<schema module=\"game.x\"><component name=\"A\"/></schema>",
    )]);
    assert!(bad_xml.has_errors());
}

#[test]
fn lockfile_check_and_update_flow() {
    let combat = combat_source();
    let schema = combat_schema(&combat);
    let modules: Vec<&resonate_schemas::CompiledModule> = schema.modules.values().collect();
    let mut diags = DiagnosticBag::new();
    let initial = update_lock(&modules, None, "lock", &mut diags);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    let text = serialize_lock(&initial);
    assert!(text.ends_with('\n'));
    let parsed = parse_lock("lock", &text, &mut diags).unwrap();
    assert_eq!(parsed, initial);

    let mut diags = DiagnosticBag::new();
    check_lock(&modules, &initial, "lock", &mut diags);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());

    // Same-version shape change must be rejected both by check and update.
    let changed = combat_source().replace("min=\"0\" default=\"100\"", "min=\"0\" default=\"99\"");
    let schema2 = combat_schema(&changed);
    let modules2: Vec<&resonate_schemas::CompiledModule> = schema2.modules.values().collect();
    let mut diags = DiagnosticBag::new();
    check_lock(&modules2, &initial, "lock", &mut diags);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == "lock.shape-mismatch")
    );
    let mut diags = DiagnosticBag::new();
    update_lock(&modules2, Some(&initial), "lock", &mut diags);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == "lock.shape-mismatch")
    );

    // New version requires a migration and lock update.
    let v2 = combat_source()
        .replace(
            "<component name=\"Health\" version=\"1\">",
            "<component name=\"Health\" version=\"2\">\n    <migrate from=\"1\" to=\"2\"/>",
        )
        .replace("min=\"0\" default=\"100\"", "min=\"0\" default=\"99\"");
    let schema3 = combat_schema(&v2);
    let modules3: Vec<&resonate_schemas::CompiledModule> = schema3.modules.values().collect();
    let mut diags = DiagnosticBag::new();
    check_lock(&modules3, &initial, "lock", &mut diags);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == "lock.version-missing")
    );
    let mut diags = DiagnosticBag::new();
    let updated = update_lock(&modules3, Some(&initial), "lock", &mut diags);
    assert!(!diags.has_errors(), "{:?}", diags.diagnostics());
    let updated_type = &updated.modules["game.combat"].types["game.combat.Health"];
    assert!(updated_type.accepted_versions.contains_key("1"));
    assert!(updated_type.accepted_versions.contains_key("2"));
    assert_eq!(updated_type.migrations.len(), 1);

    // Version rollback fails.
    let rollback = combat_source();
    let schema4 = combat_schema(&rollback);
    let modules4: Vec<&resonate_schemas::CompiledModule> = schema4.modules.values().collect();
    let mut diags = DiagnosticBag::new();
    update_lock(&modules4, Some(&updated), "lock", &mut diags);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == "lock.version-rollback")
    );
}

#[test]
fn codegen_is_deterministic_and_contains_layout_checks() {
    let schema = combat_schema(&combat_source());
    let combat = schema.modules.get("game.combat").unwrap();
    let rust_a = generate_rust(combat);
    let rust_b = generate_rust(combat);
    assert_eq!(rust_a, rust_b);
    assert!(rust_a.contains("pub mod game_combat"));
    assert!(rust_a.contains("size_of::<Health>() == 60"));
    assert!(rust_a.contains("offset_of!(Health, target) == 32"));
    assert!(rust_a.contains("pub fn register(registry: &mut resonate_schemas::SchemaRegistry)"));
    assert!(rust_a.contains("FieldType::Array"));
    assert!(rust_a.contains("FieldType::Builtin(resonate_schemas::BuiltinType::F32)"));
    let csharp_a = generate_csharp(combat);
    let csharp_b = generate_csharp(combat);
    assert_eq!(csharp_a, csharp_b);
    assert!(csharp_a.contains("public struct Health"));
    assert!(csharp_a.contains("public const int Size = 60;"));
    assert!(csharp_a.contains("public static void Verify()"));
    let metadata = generate_metadata(combat);
    assert_eq!(metadata["module"], "game.combat");
    assert_eq!(
        metadata["components"][0]["qualified_name"],
        "game.combat.Health"
    );
    assert_eq!(metadata["components"][0]["layout"]["size"], 60);
}

#[test]
fn registry_registers_components_and_rejects_conflicts() {
    let schema = combat_schema(&combat_source());
    let combat = schema.modules.get("game.combat").unwrap();
    let mut registry = SchemaRegistry::new();
    registry.register_module(combat).unwrap();
    assert_eq!(registry.len(), 1);
    let health = registry
        .component_by_name("game.combat.Health")
        .unwrap()
        .clone();
    assert_eq!(health.layout.size, 60);
    // Idempotent re-registration.
    registry.register_module(combat).unwrap();
    let mut other = health.clone();
    other.version = 2;
    assert_eq!(
        registry.register_component(other),
        Err(RegistryError::ConflictingComponent {
            qualified_name: "game.combat.Health".to_string()
        })
    );
    let mut collided = health.clone();
    collided.qualified_name = "game.other.Health".to_string();
    assert!(matches!(
        registry.register_component(collided),
        Err(RegistryError::DuplicateTypeId { .. })
    ));
}

#[test]
fn registry_registers_enums_bitmasks_and_structs() {
    let schema = combat_schema(&combat_source());
    let combat = schema.modules.get("game.combat").unwrap();
    let mut registry = SchemaRegistry::new();
    registry.register_module(combat).unwrap();
    let flags = registry
        .enum_by_name("game.combat.HealthFlags")
        .unwrap()
        .clone();
    assert_eq!(flags.width, resonate_schemas::BuiltinType::U8);
    assert_eq!(flags.values.len(), 2);
    let damage = registry.bitmask_by_name("game.combat.DamageType").unwrap();
    assert_eq!(damage.values[1].bit, 3);
    assert!(registry.struct_by_name("game.combat.Rect").is_some());
    assert!(registry.enum_by_name("game.combat.Missing").is_none());

    // Idempotent re-registration succeeds; conflicting definitions fail.
    registry.register_enum(flags.clone()).unwrap();
    let mut conflicting = flags;
    conflicting.values[0].value = 9;
    assert_eq!(
        registry.register_enum(conflicting),
        Err(RegistryError::DuplicateName {
            qualified_name: "game.combat.HealthFlags (enum)".to_string()
        })
    );
    let mut rect = registry.struct_by_name("game.combat.Rect").unwrap().clone();
    rect.layout.size += 4;
    assert_eq!(
        registry.register_struct(rect),
        Err(RegistryError::DuplicateName {
            qualified_name: "game.combat.Rect (struct)".to_string()
        })
    );
}

#[test]
fn lock_json_roundtrip_preserves_shape() {
    let schema = combat_schema(&combat_source());
    let modules: Vec<&resonate_schemas::CompiledModule> = schema.modules.values().collect();
    let mut diags = DiagnosticBag::new();
    let lock = update_lock(&modules, None, "lock", &mut diags);
    let text = serialize_lock(&lock);
    let parsed = parse_lock("lock", &text, &mut diags).unwrap();
    assert_eq!(lock, parsed);
    let empty = LockFile::empty();
    check_lock(&modules, &empty, "lock", &mut diags);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == "lock.module-missing")
    );
}
