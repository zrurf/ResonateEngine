use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use resonate_ecs::{
    CommandBuffer, ComponentValue, EcsError, Entity, Phase, QueryFilter, SystemSpec, World,
};
use resonate_math::{Mat4, Quat, Transform, Vec3};
use resonate_scene::{
    Scene, SceneComponent, SceneDocument, SceneError, child_of_type_id, document_root_type_id,
    encode_scene_component, node_meta_type_id, transform_type_id, world_transform_type_id,
};
use resonate_schemas::{
    BitmaskType, BitmaskValue, BuiltinType, CompiledField, CompiledModule, ComponentType, EnumType,
    EnumValue, FieldConstraints, FieldLayout, FieldType, SchemaRegistry, StructType, TypeLayout,
    stable_type_id,
};

const SCENE_XML: &str = r#"<scene>
  <node key="root" type="game.Root">
    <node key="left" type="game.Leaf"/>
    <node key="right" type="game.Group">
      <node key="grandchild" type="game.Leaf"/>
    </node>
  </node>
</scene>"#;

#[test]
fn loads_scene_xml_into_ecs_and_queries_hierarchy() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let commit = scene
        .load_xml(&mut world, "test.rscene", SCENE_XML)
        .unwrap();
    assert_eq!(commit.document_id, 1);
    assert_eq!(commit.entities.len(), 4);
    assert_eq!(world.entity_count(), 4);
    assert_eq!(commit.root, commit.entities[0]);

    let info = scene.document(1).unwrap();
    assert_eq!(info.root, commit.root);
    assert_eq!(info.nodes.len(), 4);
    assert_eq!(
        scene.entity_for_key(1, "grandchild"),
        Some(commit.entities[3])
    );

    let root = commit.root;
    assert_eq!(scene.parent(&world, root), None);
    assert!(
        world
            .component_bytes(root, document_root_type_id())
            .is_some()
    );
    let left = scene.entity_for_key(1, "left").unwrap();
    let right = scene.entity_for_key(1, "right").unwrap();
    let grandchild = scene.entity_for_key(1, "grandchild").unwrap();
    assert_eq!(scene.parent(&world, left), Some(root));
    assert_eq!(scene.parent(&world, right), Some(root));
    assert_eq!(scene.parent(&world, grandchild), Some(right));
    assert!(
        world
            .component_bytes(left, document_root_type_id())
            .is_none()
    );
    assert!(world.component_bytes(left, child_of_type_id()).is_some());
    assert_eq!(scene.children(&world, root), vec![left, right]);
    assert_eq!(scene.children(&world, right), vec![grandchild]);
    assert!(scene.children(&world, left).is_empty());

    let meta = scene.node_meta(&world, grandchild).unwrap();
    assert_eq!(meta.document_id, 1);
    assert_eq!(
        meta.key_hash,
        resonate_schemas::stable_type_id("grandchild")
    );
    assert_eq!(
        meta.node_type_hash,
        resonate_schemas::stable_type_id("game.Leaf")
    );
    assert!(
        world
            .component_bytes(grandchild, node_meta_type_id())
            .is_some()
    );
    assert_eq!(scene.node_order(&world, right), 1);
    assert_eq!(scene.node_order(&world, grandchild), 0);

    // Change sets include created entities and components.
    assert_eq!(commit.changes.added_entities.len(), 4);
    assert!(
        commit
            .changes
            .added_components
            .iter()
            .any(|change| change.entity == left && change.type_id == child_of_type_id())
    );
}

#[test]
fn multiple_documents_are_independent_and_unload_cleanly() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let first = scene.load_xml(&mut world, "a.rscene", SCENE_XML).unwrap();
    let second_xml = r#"<scene><node key="root" type="game.Root"/></scene>"#;
    let second = scene.load_xml(&mut world, "b.rscene", second_xml).unwrap();
    assert_eq!(second.document_id, 2);
    assert_eq!(world.entity_count(), 5);
    assert_ne!(first.root, second.root);
    assert_eq!(scene.documents().count(), 2);

    let removed = scene.unload_document(&mut world, 1).unwrap();
    assert_eq!(removed.removed_entities.len(), 4);
    assert_eq!(world.entity_count(), 1);
    assert!(!world.is_alive(first.root));
    assert!(world.is_alive(second.root));
    assert!(scene.document(1).is_none());
    assert!(matches!(
        scene.unload_document(&mut world, 1),
        Err(SceneError::UnknownDocument(1))
    ));
    assert_eq!(scene.children(&world, second.root), Vec::new());
}

#[test]
fn rejects_invalid_documents_without_creating_entities() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let duplicate =
        r#"<scene><node key="root" type="T"><node key="root" type="U"/></node></scene>"#;
    assert_eq!(
        scene.load_xml(&mut world, "dup.rscene", duplicate),
        Err(SceneError::DuplicateKey("root".to_string()))
    );
    assert_eq!(world.entity_count(), 0);

    let invalid_xml = "<scene><node key=\"root\" type=\"T\"/></scene";
    assert!(matches!(
        scene.load_xml(&mut world, "bad.rscene", invalid_xml),
        Err(SceneError::Xml(_))
    ));
    assert_eq!(world.entity_count(), 0);

    let missing_type = r#"<scene><node key="root"/></scene>"#;
    assert!(matches!(
        scene.load_xml(&mut world, "missing.rscene", missing_type),
        Err(SceneError::InvalidDocument(_))
    ));
    let extra_attr = r#"<scene><node key="root" type="T" extra="x"/></scene>"#;
    assert!(matches!(
        scene.load_xml(&mut world, "attr.rscene", extra_attr),
        Err(SceneError::InvalidDocument(_))
    ));
    let multiple_roots = r#"<scene><node key="a" type="T"/><node key="b" type="T"/></scene>"#;
    assert!(matches!(
        scene.load_xml(&mut world, "roots.rscene", multiple_roots),
        Err(SceneError::InvalidDocument(_))
    ));
    assert_eq!(world.entity_count(), 0);
}

fn entity_bytes(entity: Entity) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8);
    bytes.extend_from_slice(&entity.index().to_ne_bytes());
    bytes.extend_from_slice(&entity.generation().to_ne_bytes());
    bytes
}

#[test]
fn hierarchy_relations_stay_consistent_across_reparent_despawn_and_reuse() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let commit = scene
        .load_xml(&mut world, "test.rscene", SCENE_XML)
        .unwrap();
    let root = commit.root;
    let left = scene.entity_for_key(1, "left").unwrap();
    let right = scene.entity_for_key(1, "right").unwrap();
    let grandchild = scene.entity_for_key(1, "grandchild").unwrap();
    let components = scene.components();

    let mut buffer = CommandBuffer::new();
    buffer.set_component(
        left,
        ComponentValue::new(components.child_of, entity_bytes(right)),
    );
    buffer.set_component(
        left,
        ComponentValue::new(components.node_order, 9u32.to_ne_bytes().to_vec()),
    );
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(scene.parent(&world, left), Some(right));
    assert_eq!(scene.children(&world, root), vec![right]);
    assert_eq!(scene.children(&world, right), vec![grandchild, left]);

    // Raw component/block writes cannot desynchronize the reverse relation index.
    let errors = Arc::new(Mutex::new(Vec::<EcsError>::new()));
    let captured = Arc::clone(&errors);
    let replacement = entity_bytes(root);
    world
        .add_system(
            SystemSpec::new("scene.reject-bypass", Phase::Update)
                .reads(components.child_of)
                .writes(components.child_of),
            move |ctx| {
                if let Err(error) = ctx.write_component(left, components.child_of, &replacement) {
                    captured.lock().unwrap().push(error);
                }
                match ctx.query(QueryFilter::new().with(components.child_of)) {
                    Ok(iter) => {
                        for mut row in iter {
                            if let Err(error) = row.write(components.child_of, &replacement) {
                                captured.lock().unwrap().push(error);
                            }
                        }
                    }
                    Err(error) => captured.lock().unwrap().push(error),
                }
                let visit = ctx.visit_query_blocks(
                    QueryFilter::new().with(components.child_of),
                    &[components.child_of],
                    |_| panic!("relation columns must not be exposed as writable blocks"),
                );
                if let Err(error) = visit {
                    captured.lock().unwrap().push(error);
                }
            },
        )
        .unwrap();
    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    let errors = errors.lock().unwrap();
    assert_eq!(errors.len(), 5);
    assert!(
        errors
            .iter()
            .all(|error| *error == EcsError::RelationRequiresCommand(components.child_of))
    );
    assert_eq!(scene.parent(&world, left), Some(right));
    assert_eq!(scene.children(&world, root), vec![right]);

    // Removing the parent detaches surviving children and clears reverse entries.
    let mut buffer = CommandBuffer::new();
    buffer.despawn(right);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert!(!world.is_alive(right));
    assert_eq!(scene.parent(&world, left), None);
    assert_eq!(scene.parent(&world, grandchild), None);
    assert!(world.component_bytes(left, components.child_of).is_none());
    assert!(
        world
            .component_bytes(grandchild, components.child_of)
            .is_none()
    );
    assert!(world.relations_of(components.child_of, right).is_empty());
    assert!(scene.children(&world, right).is_empty());

    // Reusing the freed slot must not resurrect the old parent handle.
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(
        components.node_order,
        0u32.to_ne_bytes().to_vec(),
    )]);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let reused = result.spawned[0];
    assert_eq!(reused.index(), right.index());
    assert_ne!(reused, right);
    assert_eq!(scene.parent(&world, left), None);
    assert_eq!(scene.parent(&world, grandchild), None);
    assert!(scene.children(&world, reused).is_empty());
}

const TRANSFORM_SCENE_XML: &str = r#"<scene>
  <node key="root" type="game.Root" position="10 0 0" rotation="0 0 0.7071068 0.7071068" scale="2 1 1">
    <node key="child" type="game.Leaf" position="0 3 0"/>
  </node>
</scene>"#;

fn assert_vec3_near(actual: Vec3, expected: Vec3) {
    assert!(
        (actual.x - expected.x).abs() < 1e-3
            && (actual.y - expected.y).abs() < 1e-3
            && (actual.z - expected.z).abs() < 1e-3,
        "{actual:?} != {expected:?}"
    );
}

fn assert_matrix_near(actual: Mat4, expected: Mat4) {
    for column in 0..4 {
        assert_vec3_near(actual.cols[column].xyz(), expected.cols[column].xyz());
        assert!(
            (actual.cols[column].w - expected.cols[column].w).abs() < 1e-3,
            "column {column} w mismatch: {:?} != {:?}",
            actual,
            expected
        );
    }
}

#[test]
fn parses_optional_node_transforms_and_composes_world_hierarchy() {
    let document = SceneDocument::from_xml("transform.rscene", TRANSFORM_SCENE_XML).unwrap();
    assert_vec3_near(
        document.root.transform.translation,
        Vec3::new(10.0, 0.0, 0.0),
    );
    assert_vec3_near(document.root.transform.scale, Vec3::new(2.0, 1.0, 1.0));
    assert!((document.root.transform.rotation.z - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);

    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let commit = scene
        .load_xml(&mut world, "transform.rscene", TRANSFORM_SCENE_XML)
        .unwrap();
    let root = commit.root;
    let child = scene.entity_for_key(1, "child").unwrap();
    assert_eq!(
        scene.local_transform(&world, root),
        Some(document.root.transform)
    );
    assert_eq!(
        scene.local_transform(&world, child),
        Some(Transform::new(
            Vec3::new(0.0, 3.0, 0.0),
            Quat::IDENTITY,
            Vec3::ONE
        ))
    );

    // Root: T(10,0,0) * Rz(90deg) * S(2,1,1); child origin moves to (7,0,0).
    let root_matrix = scene.world_matrix(&world, root).unwrap();
    assert_matrix_near(root_matrix, document.root.transform.to_matrix().unwrap());
    let child_matrix = scene.world_matrix(&world, child).unwrap();
    assert_vec3_near(
        child_matrix.transform_point(Vec3::ZERO),
        Vec3::new(7.0, 0.0, 0.0),
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, root).unwrap(),
        root_matrix,
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, child).unwrap(),
        child_matrix,
    );
    let decomposed = scene.world_transform(&world, child).unwrap();
    assert_vec3_near(decomposed.translation, Vec3::new(7.0, 0.0, 0.0));
    assert_vec3_near(decomposed.scale, Vec3::new(2.0, 1.0, 1.0));
}

#[test]
fn rejects_invalid_transform_attributes() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    for xml in [
        r#"<scene><node key="root" type="T" position="1 2"/></scene>"#,
        r#"<scene><node key="root" type="T" position="1 x 3"/></scene>"#,
        r#"<scene><node key="root" type="T" position="nan 0 0"/></scene>"#,
        r#"<scene><node key="root" type="T" rotation="0 0 0"/></scene>"#,
        r#"<scene><node key="root" type="T" rotation="0 0 0 0"/></scene>"#,
    ] {
        assert!(
            matches!(
                scene.load_xml(&mut world, "bad-transform.rscene", xml),
                Err(SceneError::InvalidDocument(_))
            ),
            "expected invalid document for {xml}"
        );
    }
    assert_eq!(world.entity_count(), 0);
}

#[test]
fn set_local_transform_propagates_world_transforms_to_descendants() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let commit = scene
        .load_xml(&mut world, "test.rscene", SCENE_XML)
        .unwrap();
    let root = commit.root;
    let right = scene.entity_for_key(1, "right").unwrap();
    let grandchild = scene.entity_for_key(1, "grandchild").unwrap();
    let left = scene.entity_for_key(1, "left").unwrap();
    assert!(world.component_bytes(right, transform_type_id()).is_some());
    assert!(
        world
            .component_bytes(right, world_transform_type_id())
            .is_some()
    );

    let local = Transform::new(
        Vec3::new(1.0, 2.0, 3.0),
        Quat::from_euler_xyz(Vec3::new(0.0, 0.0, 0.5)),
        Vec3::new(2.0, 2.0, 2.0),
    );
    scene.set_local_transform(&mut world, right, local).unwrap();
    assert_eq!(scene.local_transform(&world, right), Some(local));
    let right_matrix = local.to_matrix().unwrap();
    assert_matrix_near(
        scene.stored_world_matrix(&world, right).unwrap(),
        right_matrix,
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, grandchild).unwrap(),
        right_matrix,
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, root).unwrap(),
        Mat4::IDENTITY,
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, left).unwrap(),
        Mat4::IDENTITY,
    );

    let invalid = Transform::new(Vec3::new(f32::NAN, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
    assert!(matches!(
        scene.set_local_transform(&mut world, right, invalid),
        Err(SceneError::InvalidTransform(_))
    ));
    assert_eq!(scene.local_transform(&world, right), Some(local));
}

#[test]
fn instantiate_applies_root_transform_and_keeps_instances_independent() {
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    let document = SceneDocument::from_xml("prefab.rscene", SCENE_XML).unwrap();
    let first_placement = Transform::new(
        Vec3::new(5.0, 0.0, 1.0),
        Quat::IDENTITY,
        Vec3::new(2.0, 2.0, 2.0),
    );
    let second_placement = Transform::new(Vec3::new(-5.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
    let first = scene
        .instantiate(&mut world, &document, "first", first_placement)
        .unwrap();
    let second = scene
        .instantiate(&mut world, &document, "second", second_placement)
        .unwrap();
    assert_ne!(first.document_id, second.document_id);
    assert_eq!(scene.documents().count(), 2);
    assert_eq!(
        scene.local_transform(&world, first.root),
        Some(first_placement)
    );

    let first_left = scene.entity_for_key(first.document_id, "left").unwrap();
    let first_child = scene
        .entity_for_key(first.document_id, "grandchild")
        .unwrap();
    assert_eq!(
        scene.local_transform(&world, first_left),
        Some(Transform::IDENTITY)
    );
    let first_matrix = first_placement.to_matrix().unwrap();
    assert_matrix_near(
        scene.world_matrix(&world, first.root).unwrap(),
        first_matrix,
    );
    assert_matrix_near(
        scene.world_matrix(&world, first_left).unwrap(),
        first_matrix,
    );
    assert_matrix_near(
        scene.stored_world_matrix(&world, first_child).unwrap(),
        first_matrix,
    );
    let second_matrix = second_placement.to_matrix().unwrap();
    assert_matrix_near(
        scene.world_matrix(&world, second.root).unwrap(),
        second_matrix,
    );

    scene
        .unload_document(&mut world, first.document_id)
        .unwrap();
    assert!(world.is_alive(second.root));
    assert_matrix_near(
        scene.world_matrix(&world, second.root).unwrap(),
        second_matrix,
    );
    assert_eq!(scene.documents().count(), 1);
}

#[test]
fn scene_document_roundtrips_components_transforms_and_escaping() {
    let xml = r#"<scene>
  <node key="root" type="game.Root" position="1.5 -2 3" rotation="0 0 0.7071068 0.7071068" scale="2 2 2">
    <component type="render.MeshInstance" mesh="11" material="22" label="a &amp; &quot;b&quot; &lt;c&gt;"/>
    <node key="leaf" type="game.Leaf">
      <component type="game.Health" max="100"/>
    </node>
  </node>
</scene>"#;
    let parsed = SceneDocument::from_xml("roundtrip.rscene", xml).unwrap();
    assert_eq!(parsed.root.components.len(), 1);
    assert_eq!(
        parsed.root.components[0]
            .fields
            .get("label")
            .map(String::as_str),
        Some("a & \"b\" <c>")
    );
    assert_eq!(parsed.root.children[0].components.len(), 1);
    assert_eq!(
        parsed.root.children[0].components[0]
            .fields
            .get("max")
            .map(String::as_str),
        Some("100")
    );

    let serialized = parsed.to_xml();
    let reparsed = SceneDocument::from_xml("roundtrip.rscene", &serialized).unwrap();
    assert_eq!(reparsed, parsed);
    assert_eq!(reparsed.to_xml(), serialized);
    assert!(serialized.contains("<node key=\"leaf\" type=\"game.Leaf\">"));
    assert!(serialized.contains("label=\"a &amp; &quot;b&quot; &lt;c&gt;\""));
}

fn component_descriptor(qualified_name: &str, fields: Vec<CompiledField>) -> ComponentType {
    let module = qualified_name
        .split('.')
        .next()
        .unwrap_or("test")
        .to_string();
    let name = qualified_name
        .rsplit('.')
        .next()
        .unwrap_or(qualified_name)
        .to_string();
    let size = fields
        .iter()
        .map(|field| field.layout.size)
        .max()
        .unwrap_or(0);
    ComponentType {
        type_id: stable_type_id(qualified_name),
        qualified_name: qualified_name.to_string(),
        module,
        name,
        version: 1,
        derived: false,
        fields,
        layout: TypeLayout { size, align: 4 },
        layout_hash: format!("test:{qualified_name}"),
        migrations: Vec::new(),
    }
}

fn f32_field(name: &str) -> CompiledField {
    CompiledField {
        name: name.to_string(),
        ty: FieldType::Builtin(BuiltinType::F32),
        type_name: "f32".to_string(),
        constraints: FieldConstraints::default(),
        layout: FieldLayout {
            name: name.to_string(),
            type_name: "f32".to_string(),
            offset: 0,
            size: 4,
            align: 4,
            presence_offset: None,
            value_offset: None,
        },
    }
}

#[test]
fn validates_generic_components_against_schema_registry() {
    let mut registry = SchemaRegistry::new();
    registry
        .register_component(component_descriptor("game.Health", vec![f32_field("max")]))
        .unwrap();
    registry
        .register_component(component_descriptor("render.MeshInstance", Vec::new()))
        .unwrap();
    let valid = SceneDocument::from_xml(
        "valid.rscene",
        r#"<scene>
  <node key="root" type="game.Root">
    <component type="render.MeshInstance" mesh="11" material="22"/>
    <node key="leaf" type="game.Leaf">
      <component type="game.Health" max="100"/>
    </node>
  </node>
</scene>"#,
    )
    .unwrap();
    valid.validate_components(&registry).unwrap();

    let unknown_field = SceneDocument::from_xml(
        "unknown-field.rscene",
        r#"<scene><node key="root" type="game.Root"><component type="game.Health" mana="5"/></node></scene>"#,
    )
    .unwrap();
    assert_eq!(
        unknown_field.validate_components(&registry),
        Err(SceneError::UnknownComponentField {
            component: "game.Health".to_string(),
            field: "mana".to_string(),
        })
    );

    let unknown_component = SceneDocument::from_xml(
        "unknown-component.rscene",
        r#"<scene><node key="root" type="game.Root"><component type="game.Unknown" x="1"/></node></scene>"#,
    )
    .unwrap();
    assert_eq!(
        unknown_component.validate_components(&registry),
        Err(SceneError::UnknownComponent("game.Unknown".to_string()))
    );

    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    assert!(matches!(
        scene.load_document(&mut world, &unknown_component, "unknown"),
        Err(SceneError::UnknownComponent(_))
    ));
    assert_eq!(world.entity_count(), 0);

    world
        .register_component(component_descriptor("game.Health", vec![f32_field("max")]))
        .unwrap();
    world
        .register_component(component_descriptor("render.MeshInstance", Vec::new()))
        .unwrap();
    let commit = scene.load_document(&mut world, &valid, "valid").unwrap();
    assert!(world.is_alive(commit.root));
    assert!(!scene.children(&world, commit.root).is_empty());
}

fn builtin_field(name: &str, ty: BuiltinType, offset: u32) -> CompiledField {
    let (size, align) = ty.size_align();
    field_with_layout(name, FieldType::Builtin(ty), offset, size, align)
}

fn field_with_layout(
    name: &str,
    ty: FieldType,
    offset: u32,
    size: u32,
    align: u32,
) -> CompiledField {
    let type_name = ty.canonical();
    CompiledField {
        name: name.to_string(),
        ty,
        type_name: type_name.clone(),
        constraints: FieldConstraints::default(),
        layout: FieldLayout {
            name: name.to_string(),
            type_name,
            offset,
            size,
            align,
            presence_offset: None,
            value_offset: None,
        },
    }
}

fn stats_descriptor() -> ComponentType {
    let mut descriptor = component_descriptor(
        "game.Stats",
        vec![
            builtin_field("level", BuiltinType::U32, 0),
            builtin_field("speed", BuiltinType::F32, 4),
            builtin_field("offset", BuiltinType::Vec3, 8),
            builtin_field("alive", BuiltinType::Bool, 20),
        ],
    );
    descriptor.layout = TypeLayout { size: 24, align: 4 };
    if let Some(speed) = descriptor
        .fields
        .iter_mut()
        .find(|field| field.name == "speed")
    {
        speed.constraints.default = Some("1.5".to_string());
    }
    descriptor
}

#[test]
fn generic_components_encode_into_ecs_component_payloads() {
    let descriptor = stats_descriptor();
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    world.register_component(descriptor.clone()).unwrap();
    let document = SceneDocument::from_xml(
        "stats.rscene",
        r#"<scene><node key="player" type="game.Player"><component type="game.Stats" level="7" offset="1 -2 3" alive="true"/></node></scene>"#,
    )
    .unwrap();
    let commit = scene.load_document(&mut world, &document, "stats").unwrap();
    let bytes = world
        .component_bytes(commit.root, descriptor.type_id)
        .unwrap();
    assert_eq!(bytes.len(), 24);
    assert_eq!(&bytes[0..4], 7u32.to_ne_bytes());
    // Omitted field with a schema default is encoded from the default.
    assert_eq!(&bytes[4..8], 1.5f32.to_ne_bytes());
    let mut expected_offset = Vec::new();
    for value in [1.0f32, -2.0, 3.0] {
        expected_offset.extend_from_slice(&value.to_ne_bytes());
    }
    assert_eq!(&bytes[8..20], expected_offset.as_slice());
    assert_eq!(bytes[20], 1);
    assert_eq!(&bytes[21..24], &[0, 0, 0]);

    let entity_count = world.entity_count();
    let missing = SceneDocument::from_xml(
        "missing.rscene",
        r#"<scene><node key="player" type="game.Player"><component type="game.Stats" level="7" alive="true"/></node></scene>"#,
    )
    .unwrap();
    assert_eq!(
        scene.load_document(&mut world, &missing, "missing"),
        Err(SceneError::MissingComponentField {
            component: "game.Stats".to_string(),
            field: "offset".to_string(),
        })
    );
    assert_eq!(world.entity_count(), entity_count);

    let invalid = SceneDocument::from_xml(
        "invalid.rscene",
        r#"<scene><node key="player" type="game.Player"><component type="game.Stats" level="4294967296" offset="1 2 3" alive="true"/></node></scene>"#,
    )
    .unwrap();
    assert!(matches!(
        scene.load_document(&mut world, &invalid, "invalid"),
        Err(SceneError::InvalidComponentValue { .. })
    ));
    assert_eq!(world.entity_count(), entity_count);

    let arrays = component_descriptor(
        "game.Named",
        vec![field_with_layout(
            "values",
            FieldType::Array {
                element: Box::new(FieldType::Builtin(BuiltinType::F32)),
                len: 2,
            },
            0,
            8,
            4,
        )],
    );
    world.register_component(arrays.clone()).unwrap();
    let arrays_document = SceneDocument::from_xml(
        "named.rscene",
        r#"<scene><node key="player" type="game.Player"><component type="game.Named" values="[1, 2]"/></node></scene>"#,
    )
    .unwrap();
    let arrays_commit = scene
        .load_document(&mut world, &arrays_document, "named")
        .unwrap();
    let bytes = world
        .component_bytes(arrays_commit.root, arrays.type_id)
        .unwrap();
    assert_eq!(bytes.len(), 8);
    assert_eq!(&bytes[0..4], 1.0f32.to_ne_bytes());
    assert_eq!(&bytes[4..8], 2.0f32.to_ne_bytes());
    assert_eq!(world.entity_count(), entity_count + 1);
}

fn split_qualified_name(qualified_name: &str) -> (String, String) {
    let module = qualified_name
        .split('.')
        .next()
        .unwrap_or("test")
        .to_string();
    let name = qualified_name
        .rsplit('.')
        .next()
        .unwrap_or(qualified_name)
        .to_string();
    (module, name)
}

fn enum_type(qualified_name: &str, width: BuiltinType, values: &[(&str, i128)]) -> EnumType {
    let (module, name) = split_qualified_name(qualified_name);
    EnumType {
        type_id: stable_type_id(qualified_name),
        qualified_name: qualified_name.to_string(),
        module,
        name,
        width,
        values: values
            .iter()
            .map(|(value_name, value)| EnumValue {
                name: (*value_name).to_string(),
                value: *value,
            })
            .collect(),
    }
}

fn bitmask_type(qualified_name: &str, width: BuiltinType, values: &[(&str, u32)]) -> BitmaskType {
    let (module, name) = split_qualified_name(qualified_name);
    BitmaskType {
        type_id: stable_type_id(qualified_name),
        qualified_name: qualified_name.to_string(),
        module,
        name,
        width,
        values: values
            .iter()
            .map(|(value_name, bit)| BitmaskValue {
                name: (*value_name).to_string(),
                bit: *bit,
                raw: 1u64 << bit,
            })
            .collect(),
    }
}

fn actor_module() -> CompiledModule {
    let mut actor = component_descriptor(
        "game.Actor",
        vec![
            field_with_layout("state", FieldType::Enum("game.Mode".to_string()), 0, 4, 4),
            field_with_layout(
                "flags",
                FieldType::Bitmask("game.Flags".to_string()),
                4,
                4,
                4,
            ),
            builtin_field("owner", BuiltinType::Entity, 8),
            builtin_field("mesh", BuiltinType::Asset("mesh".to_string()), 16),
        ],
    );
    actor.layout = TypeLayout { size: 24, align: 4 };
    CompiledModule {
        name: "game".to_string(),
        version: 1,
        file: "game.rschema".to_string(),
        imports: Vec::new(),
        enums: vec![enum_type(
            "game.Mode",
            BuiltinType::U32,
            &[("idle", 0), ("run", 1)],
        )],
        bitmasks: vec![bitmask_type(
            "game.Flags",
            BuiltinType::U32,
            &[("visible", 0), ("solid", 1)],
        )],
        structs: Vec::new(),
        components: vec![actor],
        nodes: Vec::new(),
    }
}

#[test]
fn generic_components_encode_enum_bitmask_and_handle_fields() {
    let module = actor_module();
    let actor = module.components[0].clone();
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    world.register_module(&module).unwrap();
    assert!(world.schema_registry().enum_by_name("game.Mode").is_some());
    assert!(
        world
            .schema_registry()
            .bitmask_by_name("game.Flags")
            .is_some()
    );

    let document = SceneDocument::from_xml(
        "actor.rscene",
        r#"<scene><node key="player" type="game.Player"><component type="game.Actor" state="run" flags="visible | solid" owner="3:7" mesh="42:1"/></node></scene>"#,
    )
    .unwrap();
    let commit = scene.load_document(&mut world, &document, "actor").unwrap();
    let bytes = world.component_bytes(commit.root, actor.type_id).unwrap();
    assert_eq!(bytes.len(), 24);
    assert_eq!(&bytes[0..4], 1u32.to_ne_bytes());
    assert_eq!(&bytes[4..8], 3u32.to_ne_bytes());
    assert_eq!(&bytes[8..12], 3u32.to_ne_bytes());
    assert_eq!(&bytes[12..16], 7u32.to_ne_bytes());
    assert_eq!(&bytes[16..20], 42u32.to_ne_bytes());
    assert_eq!(&bytes[20..24], 1u32.to_ne_bytes());

    // Numeric enum values, raw flag tokens, comma/space separators and empty
    // handles are accepted as well.
    let raw = SceneDocument::from_xml(
        "raw.rscene",
        r#"<scene><node key="raw" type="game.Player"><component type="game.Actor" state="0" flags="0x1, 2" owner="" mesh="0:0"/></node></scene>"#,
    )
    .unwrap();
    let raw_commit = scene.load_document(&mut world, &raw, "raw").unwrap();
    let raw_bytes = world
        .component_bytes(raw_commit.root, actor.type_id)
        .unwrap();
    assert_eq!(&raw_bytes[0..4], 0u32.to_ne_bytes());
    assert_eq!(&raw_bytes[4..8], 3u32.to_ne_bytes());
    assert_eq!(&raw_bytes[8..16], &[0u8; 8]);
    assert_eq!(&raw_bytes[16..24], &[0u8; 8]);

    let entity_count = world.entity_count();
    for (attributes, field) in [
        (
            r#"state="jump" flags="visible" owner="0:0" mesh="0:0""#,
            "state",
        ),
        (
            r#"state="4294967296" flags="visible" owner="0:0" mesh="0:0""#,
            "state",
        ),
        (
            r#"state="run" flags="visible | ghost" owner="0:0" mesh="0:0""#,
            "flags",
        ),
        (
            r#"state="run" flags="visible" owner="3" mesh="0:0""#,
            "owner",
        ),
    ] {
        let xml = format!(
            r#"<scene><node key="player" type="game.Player"><component type="game.Actor" {attributes}/></node></scene>"#
        );
        let invalid = SceneDocument::from_xml("invalid.rscene", &xml).unwrap();
        match scene.load_document(&mut world, &invalid, "invalid") {
            Err(SceneError::InvalidComponentValue {
                component,
                field: actual,
                reason,
            }) => {
                assert_eq!(component, "game.Actor");
                assert_eq!(actual, field, "{reason}");
                assert!(!reason.is_empty());
            }
            other => {
                panic!("expected InvalidComponentValue for {attributes}, got {other:?}")
            }
        }
    }
    assert_eq!(world.entity_count(), entity_count);

    // A descriptor referencing an unregistered enum is rejected by the codec.
    let missing_enum = component_descriptor(
        "game.MissingEnum",
        vec![field_with_layout(
            "state",
            FieldType::Enum("game.Unknown".to_string()),
            0,
            4,
            4,
        )],
    );
    let component = SceneComponent {
        type_name: "game.MissingEnum".to_string(),
        fields: BTreeMap::from([("state".to_string(), "idle".to_string())]),
    };
    let error =
        encode_scene_component(&component, &missing_enum, world.schema_registry()).unwrap_err();
    match error {
        SceneError::InvalidComponentValue {
            component,
            field,
            reason,
        } => {
            assert_eq!(component, "game.MissingEnum");
            assert_eq!(field, "state");
            assert!(reason.contains("game.Unknown"), "{reason}");
        }
        other => panic!("expected InvalidComponentValue, got {other:?}"),
    }
    assert_eq!(world.entity_count(), entity_count);
}

fn struct_type(
    qualified_name: &str,
    fields: Vec<CompiledField>,
    size: u32,
    align: u32,
) -> StructType {
    let (module, name) = split_qualified_name(qualified_name);
    StructType {
        type_id: stable_type_id(qualified_name),
        qualified_name: qualified_name.to_string(),
        module,
        name,
        fields,
        layout: TypeLayout { size, align },
        layout_hash: format!("test:{qualified_name}"),
    }
}

fn rect_struct() -> StructType {
    let mut width = builtin_field("w", BuiltinType::F32, 8);
    width.constraints.default = Some("2.0".to_string());
    struct_type(
        "game.Rect",
        vec![
            builtin_field("x", BuiltinType::F32, 0),
            builtin_field("y", BuiltinType::F32, 4),
            width,
        ],
        12,
        4,
    )
}

fn rigid_module() -> CompiledModule {
    let rect = rect_struct();
    let bounds = struct_type(
        "game.Bounds",
        vec![
            field_with_layout("rect", FieldType::Struct("game.Rect".to_string()), 0, 12, 4),
            builtin_field("pad", BuiltinType::F32, 12),
        ],
        16,
        4,
    );
    let sample = struct_type(
        "game.Sample",
        vec![field_with_layout(
            "values",
            FieldType::Array {
                element: Box::new(FieldType::Builtin(BuiltinType::F32)),
                len: 2,
            },
            0,
            8,
            4,
        )],
        8,
        4,
    );
    let mut rigid = component_descriptor(
        "game.Rigid",
        vec![
            field_with_layout(
                "bounds",
                FieldType::Struct("game.Bounds".to_string()),
                0,
                16,
                4,
            ),
            field_with_layout("tag", FieldType::Enum("game.Mode".to_string()), 16, 4, 4),
            builtin_field("owner", BuiltinType::Entity, 20),
        ],
    );
    rigid.layout = TypeLayout { size: 28, align: 4 };
    let with_array = component_descriptor(
        "game.WithArray",
        vec![field_with_layout(
            "sample",
            FieldType::Struct("game.Sample".to_string()),
            0,
            8,
            4,
        )],
    );
    let with_missing = component_descriptor(
        "game.WithMissing",
        vec![field_with_layout(
            "missing",
            FieldType::Struct("game.Missing".to_string()),
            0,
            8,
            4,
        )],
    );
    CompiledModule {
        name: "game".to_string(),
        version: 1,
        file: "game.rschema".to_string(),
        imports: Vec::new(),
        enums: vec![enum_type(
            "game.Mode",
            BuiltinType::U32,
            &[("idle", 0), ("run", 1)],
        )],
        bitmasks: Vec::new(),
        structs: vec![rect, bounds, sample],
        components: vec![rigid, with_array, with_missing],
        nodes: Vec::new(),
    }
}

#[test]
fn generic_components_encode_nested_struct_fields() {
    let module = rigid_module();
    let rigid = module.components[0].clone();
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    world.register_module(&module).unwrap();
    assert!(
        world
            .schema_registry()
            .struct_by_name("game.Rect")
            .is_some()
    );
    assert!(
        world
            .schema_registry()
            .struct_by_name("game.Unknown")
            .is_none()
    );

    let document = SceneDocument::from_xml(
        "rigid.rscene",
        r#"<scene><node key="actor" type="game.Player"><component type="game.Rigid" bounds="{ rect={x=1.5, y=-2}, pad=0.5 }" tag="run" owner="4:2"/></node></scene>"#,
    )
    .unwrap();
    let commit = scene.load_document(&mut world, &document, "rigid").unwrap();
    let bytes = world.component_bytes(commit.root, rigid.type_id).unwrap();
    assert_eq!(bytes.len(), 28);
    assert_eq!(&bytes[0..4], 1.5f32.to_ne_bytes());
    assert_eq!(&bytes[4..8], (-2.0f32).to_ne_bytes());
    // Omitted nested struct field falls back to its schema default.
    assert_eq!(&bytes[8..12], 2.0f32.to_ne_bytes());
    assert_eq!(&bytes[12..16], 0.5f32.to_ne_bytes());
    assert_eq!(&bytes[16..20], 1u32.to_ne_bytes());
    assert_eq!(&bytes[20..24], 4u32.to_ne_bytes());
    assert_eq!(&bytes[24..28], 2u32.to_ne_bytes());

    let entity_count = world.entity_count();
    for (attributes, expected_field, expected_reason) in [
        (
            r#"bounds="1 2 3" tag="run" owner="0:0""#,
            "bounds",
            "expected struct",
        ),
        (
            r#"bounds="{ rect={x=1, y=2}, extra=1 }" tag="run" owner="0:0""#,
            "bounds.extra",
            "unknown field",
        ),
        (
            r#"bounds="{ rect={x=bad, y=2}, pad=0.5 }" tag="run" owner="0:0""#,
            "bounds.rect.x",
            "expected f32",
        ),
    ] {
        let xml = format!(
            r#"<scene><node key="actor" type="game.Player"><component type="game.Rigid" {attributes}/></node></scene>"#
        );
        let invalid = SceneDocument::from_xml("invalid.rscene", &xml).unwrap();
        match scene.load_document(&mut world, &invalid, "invalid") {
            Err(SceneError::InvalidComponentValue {
                component,
                field,
                reason,
            }) => {
                assert_eq!(component, "game.Rigid");
                assert_eq!(field, expected_field, "{reason}");
                assert!(reason.contains(expected_reason), "{reason}");
            }
            other => {
                panic!("expected InvalidComponentValue for {attributes}, got {other:?}")
            }
        }
    }
    assert_eq!(world.entity_count(), entity_count);

    let missing = SceneDocument::from_xml(
        "missing.rscene",
        r#"<scene><node key="actor" type="game.Player"><component type="game.Rigid" bounds="{ rect={y=2}, pad=0.5 }" tag="run" owner="0:0"/></node></scene>"#,
    )
    .unwrap();
    assert_eq!(
        scene.load_document(&mut world, &missing, "missing"),
        Err(SceneError::MissingComponentField {
            component: "game.Rigid".to_string(),
            field: "bounds.rect.x".to_string(),
        })
    );

    let array_document = SceneDocument::from_xml(
        "array.rscene",
        r#"<scene><node key="actor" type="game.Player"><component type="game.WithArray" sample="{ values=[1, 2] }"/></node></scene>"#,
    )
    .unwrap();
    let array_commit = scene
        .load_document(&mut world, &array_document, "array")
        .unwrap();
    let with_array = module.components[1].clone();
    let array_bytes = world
        .component_bytes(array_commit.root, with_array.type_id)
        .unwrap();
    assert_eq!(array_bytes.len(), 8);
    assert_eq!(&array_bytes[0..4], 1.0f32.to_ne_bytes());
    assert_eq!(&array_bytes[4..8], 2.0f32.to_ne_bytes());
    let entity_count = world.entity_count();

    let unregistered_document = SceneDocument::from_xml(
        "unregistered.rscene",
        r#"<scene><node key="actor" type="game.Player"><component type="game.WithMissing" missing="{}"/></node></scene>"#,
    )
    .unwrap();
    match scene.load_document(&mut world, &unregistered_document, "unregistered") {
        Err(SceneError::InvalidComponentValue {
            component,
            field,
            reason,
        }) => {
            assert_eq!(component, "game.WithMissing");
            assert_eq!(field, "missing");
            assert!(reason.contains("game.Missing"), "{reason}");
        }
        other => panic!("expected InvalidComponentValue for unknown struct, got {other:?}"),
    }
    assert_eq!(world.entity_count(), entity_count);
}

fn array_optional_module() -> CompiledModule {
    let mut array_holder = component_descriptor(
        "game.ArrayHolder",
        vec![
            field_with_layout(
                "floats",
                FieldType::Array {
                    element: Box::new(FieldType::Builtin(BuiltinType::F32)),
                    len: 3,
                },
                0,
                12,
                4,
            ),
            field_with_layout(
                "rects",
                FieldType::Array {
                    element: Box::new(FieldType::Struct("game.Rect".to_string())),
                    len: 2,
                },
                12,
                24,
                4,
            ),
            field_with_layout(
                "nested",
                FieldType::Array {
                    element: Box::new(FieldType::Array {
                        element: Box::new(FieldType::Builtin(BuiltinType::U16)),
                        len: 2,
                    }),
                    len: 2,
                },
                36,
                8,
                2,
            ),
        ],
    );
    array_holder.layout = TypeLayout { size: 44, align: 4 };
    let mut optional_holder = component_descriptor(
        "game.OptionalHolder",
        vec![
            field_with_layout(
                "count",
                FieldType::Optional {
                    inner: Box::new(FieldType::Builtin(BuiltinType::U32)),
                },
                0,
                8,
                4,
            ),
            field_with_layout(
                "mode",
                FieldType::Optional {
                    inner: Box::new(FieldType::Enum("game.Mode".to_string())),
                },
                8,
                8,
                4,
            ),
            field_with_layout(
                "rect",
                FieldType::Optional {
                    inner: Box::new(FieldType::Struct("game.Rect".to_string())),
                },
                16,
                16,
                4,
            ),
        ],
    );
    optional_holder.layout = TypeLayout { size: 32, align: 4 };
    let entry = struct_type(
        "game.Entry",
        vec![
            field_with_layout(
                "tag",
                FieldType::Optional {
                    inner: Box::new(FieldType::Enum("game.Mode".to_string())),
                },
                0,
                8,
                4,
            ),
            builtin_field("owner", BuiltinType::Entity, 8),
        ],
        16,
        4,
    );
    let entry_holder = component_descriptor(
        "game.EntryHolder",
        vec![field_with_layout(
            "entry",
            FieldType::Struct("game.Entry".to_string()),
            0,
            16,
            4,
        )],
    );
    CompiledModule {
        name: "game".to_string(),
        version: 1,
        file: "game.rschema".to_string(),
        imports: Vec::new(),
        enums: vec![enum_type(
            "game.Mode",
            BuiltinType::U32,
            &[("idle", 0), ("run", 1)],
        )],
        bitmasks: Vec::new(),
        structs: vec![rect_struct(), entry],
        components: vec![array_holder, optional_holder, entry_holder],
        nodes: Vec::new(),
    }
}

#[test]
fn generic_components_encode_array_and_optional_fields() {
    let module = array_optional_module();
    let array_holder = module.components[0].clone();
    let optional_holder = module.components[1].clone();
    let entry_holder = module.components[2].clone();
    let mut world = World::new();
    let mut scene = Scene::new(&mut world).unwrap();
    world.register_module(&module).unwrap();

    let array_document = SceneDocument::from_xml(
        "arrays.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.ArrayHolder" floats="[1.5, -2, 0.25]" rects="[{x=1, y=2}, {x=3, y=4, w=5}]" nested="[[1, 2], [3, 4]]"/></node></scene>"#,
    )
    .unwrap();
    let commit = scene
        .load_document(&mut world, &array_document, "arrays")
        .unwrap();
    let bytes = world
        .component_bytes(commit.root, array_holder.type_id)
        .unwrap();
    assert_eq!(bytes.len(), 44);
    assert_eq!(&bytes[0..4], 1.5f32.to_ne_bytes());
    assert_eq!(&bytes[4..8], (-2.0f32).to_ne_bytes());
    assert_eq!(&bytes[8..12], 0.25f32.to_ne_bytes());
    assert_eq!(&bytes[12..16], 1.0f32.to_ne_bytes());
    assert_eq!(&bytes[16..20], 2.0f32.to_ne_bytes());
    // Nested struct element falls back to its schema default for `w`.
    assert_eq!(&bytes[20..24], 2.0f32.to_ne_bytes());
    assert_eq!(&bytes[24..28], 3.0f32.to_ne_bytes());
    assert_eq!(&bytes[28..32], 4.0f32.to_ne_bytes());
    assert_eq!(&bytes[32..36], 5.0f32.to_ne_bytes());
    assert_eq!(&bytes[36..38], 1u16.to_ne_bytes());
    assert_eq!(&bytes[38..40], 2u16.to_ne_bytes());
    assert_eq!(&bytes[40..42], 3u16.to_ne_bytes());
    assert_eq!(&bytes[42..44], 4u16.to_ne_bytes());

    // Omitted optional fields encode as absent; explicit values set presence.
    let optional_document = SceneDocument::from_xml(
        "optional.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.OptionalHolder" count="7" rect="{x=1.5, y=-2}"/></node></scene>"#,
    )
    .unwrap();
    let optional_commit = scene
        .load_document(&mut world, &optional_document, "optional")
        .unwrap();
    let bytes = world
        .component_bytes(optional_commit.root, optional_holder.type_id)
        .unwrap();
    assert_eq!(bytes.len(), 32);
    assert_eq!(bytes[0], 1);
    assert_eq!(&bytes[1..4], &[0, 0, 0]);
    assert_eq!(&bytes[4..8], 7u32.to_ne_bytes());
    assert_eq!(&bytes[8..16], &[0u8; 8]);
    assert_eq!(bytes[16], 1);
    assert_eq!(&bytes[17..20], &[0, 0, 0]);
    assert_eq!(&bytes[20..24], 1.5f32.to_ne_bytes());
    assert_eq!(&bytes[24..28], (-2.0f32).to_ne_bytes());
    assert_eq!(&bytes[28..32], 2.0f32.to_ne_bytes());

    let empty_document = SceneDocument::from_xml(
        "empty.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.OptionalHolder" count="" mode="" rect=""/></node></scene>"#,
    )
    .unwrap();
    let empty_commit = scene
        .load_document(&mut world, &empty_document, "empty")
        .unwrap();
    assert_eq!(
        world
            .component_bytes(empty_commit.root, optional_holder.type_id)
            .unwrap(),
        &[0u8; 32][..]
    );

    // Optional field inside a struct: present when authored, absent when omitted.
    let entry_document = SceneDocument::from_xml(
        "entry.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.EntryHolder" entry="{ tag=run, owner=2:3 }"/></node></scene>"#,
    )
    .unwrap();
    let entry_commit = scene
        .load_document(&mut world, &entry_document, "entry")
        .unwrap();
    let bytes = world
        .component_bytes(entry_commit.root, entry_holder.type_id)
        .unwrap();
    assert_eq!(bytes.len(), 16);
    assert_eq!(bytes[0], 1);
    assert_eq!(&bytes[1..4], &[0, 0, 0]);
    assert_eq!(&bytes[4..8], 1u32.to_ne_bytes());
    assert_eq!(&bytes[8..12], 2u32.to_ne_bytes());
    assert_eq!(&bytes[12..16], 3u32.to_ne_bytes());

    let absent_entry = SceneDocument::from_xml(
        "absent-entry.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.EntryHolder" entry="{ owner=2:3 }"/></node></scene>"#,
    )
    .unwrap();
    let absent_commit = scene
        .load_document(&mut world, &absent_entry, "absent-entry")
        .unwrap();
    let bytes = world
        .component_bytes(absent_commit.root, entry_holder.type_id)
        .unwrap();
    assert_eq!(&bytes[0..8], &[0u8; 8]);
    assert_eq!(&bytes[8..12], 2u32.to_ne_bytes());
    assert_eq!(&bytes[12..16], 3u32.to_ne_bytes());

    let entity_count = world.entity_count();
    for (attributes, expected_field, expected_reason) in [
        (
            r#"floats="[1, 2]" rects="[{x=1, y=2}, {x=3, y=4}]" nested="[[1, 2], [3, 4]]""#,
            "floats",
            "expected 3 array elements",
        ),
        (
            r#"floats="1 2 3" rects="[{x=1, y=2}, {x=3, y=4}]" nested="[[1, 2], [3, 4]]""#,
            "floats",
            "expected array",
        ),
        (
            r#"floats="[1, bad, 3]" rects="[{x=1, y=2}, {x=3, y=4}]" nested="[[1, 2], [3, 4]]""#,
            "floats[1]",
            "expected f32",
        ),
        (
            r#"floats="[1, 2, 3]" rects="[{x=1, y=2}, {x=3, y=4}]" nested="[[1, 2], [3]]""#,
            "nested[1]",
            "expected 2 array elements",
        ),
    ] {
        let xml = format!(
            r#"<scene><node key="holder" type="game.Player"><component type="game.ArrayHolder" {attributes}/></node></scene>"#
        );
        let invalid = SceneDocument::from_xml("invalid.rscene", &xml).unwrap();
        match scene.load_document(&mut world, &invalid, "invalid") {
            Err(SceneError::InvalidComponentValue {
                component,
                field,
                reason,
            }) => {
                assert_eq!(component, "game.ArrayHolder");
                assert_eq!(field, expected_field, "{reason}");
                assert!(reason.contains(expected_reason), "{reason}");
            }
            other => {
                panic!("expected InvalidComponentValue for {attributes}, got {other:?}")
            }
        }
    }

    let invalid_count = SceneDocument::from_xml(
        "bad-count.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.OptionalHolder" count="bad"/></node></scene>"#,
    )
    .unwrap();
    match scene.load_document(&mut world, &invalid_count, "bad-count") {
        Err(SceneError::InvalidComponentValue {
            component,
            field,
            reason,
        }) => {
            assert_eq!(component, "game.OptionalHolder");
            assert_eq!(field, "count");
            assert!(reason.contains("expected u32"), "{reason}");
        }
        other => panic!("expected InvalidComponentValue for optional count, got {other:?}"),
    }

    let missing_rect = SceneDocument::from_xml(
        "missing-rect.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.OptionalHolder" rect="{y=1}"/></node></scene>"#,
    )
    .unwrap();
    assert_eq!(
        scene.load_document(&mut world, &missing_rect, "missing-rect"),
        Err(SceneError::MissingComponentField {
            component: "game.OptionalHolder".to_string(),
            field: "rect.x".to_string(),
        })
    );

    let bad_entry = SceneDocument::from_xml(
        "bad-entry.rscene",
        r#"<scene><node key="holder" type="game.Player"><component type="game.EntryHolder" entry="{ tag=bad, owner=0:0 }"/></node></scene>"#,
    )
    .unwrap();
    match scene.load_document(&mut world, &bad_entry, "bad-entry") {
        Err(SceneError::InvalidComponentValue {
            component,
            field,
            reason,
        }) => {
            assert_eq!(component, "game.EntryHolder");
            assert_eq!(field, "entry.tag");
            assert!(reason.contains("unknown value"), "{reason}");
        }
        other => panic!("expected InvalidComponentValue for entry tag, got {other:?}"),
    }
    assert_eq!(world.entity_count(), entity_count);
}
