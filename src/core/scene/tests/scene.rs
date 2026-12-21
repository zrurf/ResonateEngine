use resonate_ecs::World;
use resonate_scene::{
    Scene, SceneError, child_of_type_id, document_root_type_id, node_meta_type_id,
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
