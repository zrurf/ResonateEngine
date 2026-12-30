use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetError, AssetFormatRegistry, AssetId, AssetKindRegistry, AssetRecord,
    ContentStore, MemoryVolume, encode_rasset,
};
use resonate_render::mesh::{
    COOKED_MESH_FORMAT, COOKED_MESH_FORMAT_VERSION, COOKED_MESH_KIND, COOKED_MESH_PAYLOAD_MAGIC,
    RawMesh, RawMeshError, RawVertex, parse_raw_mesh_json, register_mesh_format,
    register_mesh_kind,
};

const TRIANGLE_JSON: &str = r#"{
  "vertices": [
    {"position": [0.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 0.0]},
    {"position": [1.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [1.0, 0.0]},
    {"position": [0.0, 1.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 1.0]}
  ],
  "indices": [0, 1, 2]
}"#;

#[test]
fn raw_mesh_json_round_trips_through_payload_and_rasset() {
    let mesh = parse_raw_mesh_json(TRIANGLE_JSON).unwrap();
    assert_eq!(mesh.vertex_count(), 3);
    assert_eq!(mesh.triangle_count(), 1);
    assert_eq!(mesh.vertices[0].normal, [0.0, 0.0, 1.0]);

    let payload = mesh.to_payload().unwrap();
    assert_eq!(&payload[..8], &COOKED_MESH_PAYLOAD_MAGIC);
    assert_eq!(payload.len(), 16 + 3 * RawVertex::BYTES + 3 * 4);
    let decoded = RawMesh::from_payload(&payload).unwrap();
    assert_eq!(decoded, mesh);

    let bytes = mesh.to_bytes().unwrap();
    assert_eq!(&bytes[..8], b"RASSET\0\0");
    assert_eq!(
        &bytes[24..24 + COOKED_MESH_FORMAT.len()],
        COOKED_MESH_FORMAT.as_bytes()
    );
    let decoded = RawMesh::from_bytes(&bytes).unwrap();
    assert_eq!(decoded, mesh);
    assert_eq!(mesh.to_payload().unwrap(), decoded.to_payload().unwrap());

    let defaults = parse_raw_mesh_json(
        r#"{"vertices":[{"position":[0,0,0]},{"position":[1,0,0]},{"position":[0,1,0]}],"indices":[0,1,2]}"#,
    )
    .unwrap();
    assert_eq!(defaults.vertices[1].normal, [0.0, 0.0, 1.0]);
    assert_eq!(defaults.vertices[1].uv, [0.0, 0.0]);
}

#[test]
fn raw_mesh_rejects_invalid_sources_and_truncated_payloads() {
    assert!(matches!(
        parse_raw_mesh_json(r#"{"vertices":[],"indices":[]}"#),
        Err(RawMeshError::Source(_))
    ));
    assert!(matches!(
        parse_raw_mesh_json(
            r#"{"vertices":[{"position":[0,0,0]},{"position":[1,0,0]},{"position":[0,1,0]}],"indices":[0,1,3]}"#
        ),
        Err(RawMeshError::Source(message)) if message.contains("index")
    ));
    assert!(matches!(
        parse_raw_mesh_json(
            r#"{"vertices":[{"position":[0,0,0]},{"position":[1,0,0]},{"position":[0,1,0]}],"indices":[0,1]}"#
        ),
        Err(RawMeshError::Source(message)) if message.contains("multiple of 3")
    ));
    assert!(matches!(
        parse_raw_mesh_json(
            r#"{"vertices":[{"position":[0,0,0]},{"position":[1,0,0]},{"position":[0,1,0]}],"indices":[0,1]} trailing"#
        ),
        Err(RawMeshError::Source(_))
    ));
    assert!(
        RawMesh::new(
            vec![RawVertex {
                position: [f32::NAN, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            }],
            vec![0, 0, 0],
        )
        .is_err()
    );

    let mesh = parse_raw_mesh_json(TRIANGLE_JSON).unwrap();
    let payload = mesh.to_payload().unwrap();
    assert!(matches!(
        RawMesh::from_payload(&payload[..payload.len() - 1]),
        Err(RawMeshError::Payload(_))
    ));
    let mut bad_magic = payload.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        RawMesh::from_payload(&bad_magic),
        Err(RawMeshError::Payload(message)) if message.contains("magic")
    ));
    let mut trailing = payload.clone();
    trailing.push(0);
    assert!(matches!(
        RawMesh::from_payload(&trailing),
        Err(RawMeshError::Payload(_))
    ));

    let wrong_kind = encode_rasset("resonate.material", 1, &payload).unwrap();
    assert!(matches!(
        RawMesh::from_bytes(&wrong_kind),
        Err(RawMeshError::Asset(message)) if message.contains("format")
    ));
}

/// Tangents are an explicit vertex attribute when authored, derived from
/// triangle positions, normals and UVs when missing, and derived the same way
/// when decoding a legacy 32-byte payload that predates the tangent field.
#[test]
fn raw_mesh_tangents_are_authored_derived_and_legacy_compatible() {
    let explicit = parse_raw_mesh_json(
        r#"{
          "vertices": [
            {"position": [0.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 0.0], "tangent": [0.0, 1.0, 0.0, -1.0]},
            {"position": [1.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [1.0, 0.0], "tangent": [0.0, 1.0, 0.0, -1.0]},
            {"position": [0.0, 1.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 1.0], "tangent": [0.0, 1.0, 0.0, -1.0]}
          ],
          "indices": [0, 1, 2]
        }"#,
    )
    .unwrap();
    assert_eq!(explicit.vertices[0].tangent, [0.0, 1.0, 0.0, -1.0]);
    assert_eq!(explicit.vertices[2].tangent, [0.0, 1.0, 0.0, -1.0]);

    let derived = parse_raw_mesh_json(TRIANGLE_JSON).unwrap();
    for vertex in &derived.vertices {
        assert!(
            (vertex.tangent[0] - 1.0).abs() < 1.0e-5
                && vertex.tangent[1].abs() < 1.0e-5
                && vertex.tangent[2].abs() < 1.0e-5,
            "derived tangent should follow +U: {:?}",
            vertex.tangent
        );
        assert_eq!(vertex.tangent[3], 1.0);
    }

    let legacy = legacy_payload(&derived);
    assert_eq!(legacy.len(), 16 + 3 * RawVertex::LEGACY_BYTES + 3 * 4);
    let decoded = RawMesh::from_payload(&legacy).unwrap();
    assert_eq!(decoded, derived);
    assert_eq!(
        decoded.to_payload().unwrap().len(),
        16 + 3 * RawVertex::BYTES + 3 * 4,
        "legacy payloads re-encode with the tangent attribute"
    );

    assert!(matches!(
        parse_raw_mesh_json(
            r#"{"vertices":[
                {"position":[0,0,0],"tangent":[1,0,0]},
                {"position":[1,0,0]},
                {"position":[0,1,0]}
            ],"indices":[0,1,2]}"#
        ),
        Err(RawMeshError::Source(message)) if message.contains("tangent")
    ));
    assert!(
        RawMesh::new(
            vec![RawVertex {
                position: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [0.0, 0.0, 0.0, 1.0],
            }],
            vec![0, 0, 0],
        )
        .is_err()
    );
}

/// Encode the pre-tangent mesh payload layout (32-byte vertices) for
/// backwards-compatibility tests.
fn legacy_payload(mesh: &RawMesh) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&COOKED_MESH_PAYLOAD_MAGIC);
    bytes.extend_from_slice(&(mesh.vertices.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(mesh.indices.len() as u32).to_le_bytes());
    for vertex in &mesh.vertices {
        for value in vertex
            .position
            .iter()
            .chain(vertex.normal.iter())
            .chain(vertex.uv.iter())
        {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    for index in &mesh.indices {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    bytes
}

#[test]
fn mesh_kind_registers_and_decodes_through_content_store() {
    let mesh = parse_raw_mesh_json(TRIANGLE_JSON).unwrap();
    let artifact = mesh.to_bytes().unwrap();
    let hash = resonate_assets::ContentHash::hash(&artifact);
    let locator = resonate_assets::ChunkStore::locator_for(&hash);
    let mut volume = MemoryVolume::new();
    volume.insert(locator, artifact).unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(7),
        kind: COOKED_MESH_KIND.to_string(),
        format: COOKED_MESH_FORMAT.to_string(),
        format_version: COOKED_MESH_FORMAT_VERSION,
        chunks: vec![hash],
        size_hint: 0,
        dependencies: vec![],
    });
    let mut kinds = AssetKindRegistry::new();
    let mut formats = AssetFormatRegistry::new();
    register_mesh_kind(&mut kinds).unwrap();
    register_mesh_kind(&mut kinds).unwrap_err();
    register_mesh_format(&mut formats).unwrap();
    register_mesh_format(&mut formats).unwrap_err();
    let mut store = ContentStore::new()
        .with_kind_registry(kinds)
        .with_format_registry(formats);
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let decoded = store.load_decoded_asset(AssetId(7)).unwrap();
    assert_eq!(decoded.kind_id, COOKED_MESH_KIND);
    assert_eq!(decoded.format_id, COOKED_MESH_FORMAT);
    assert_eq!(decoded.container, resonate_assets::PayloadContainer::Rasset);
    let decoded_mesh = decoded.downcast_ref::<RawMesh>().unwrap();
    assert_eq!(decoded_mesh, &mesh);
    assert!(matches!(
        decoded.into_value::<Vec<u8>>(),
        Err(AssetError::UnexpectedDecodedType { .. })
    ));
}
