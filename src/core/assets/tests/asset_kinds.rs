use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetId,
    AssetKindDescriptor, AssetKindRegistry, AssetRecord, AssetService, BlobStore,
    CatalogCompatibility, CatalogFile, ChunkStore, ContentHash, ContentStore, CookedPayloadDecoder,
    DecodedPayload, LoadedAsset, MemoryVolume, MountId, PayloadContainer, RAW_FILE_FORMAT,
    RAW_FILE_KIND, RawFile, decode_rasset, encode_rasset, register_raw_file_types,
};

#[derive(Debug)]
struct EchoDecoder;

impl CookedPayloadDecoder for EchoDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        Ok(Box::new(payload.to_vec()))
    }
}

fn format_descriptor(id: &str, version: u32, container: PayloadContainer) -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(id, version, Arc::new(EchoDecoder)).with_container(container)
}

fn record(id: u64, kind: &str, format: &str, version: u32) -> AssetRecord {
    AssetRecord {
        id: AssetId(id),
        kind: kind.to_string(),
        format: format.to_string(),
        format_version: version,
        chunks: vec![ContentHash::hash(b"data")],
        size_hint: 4,
        dependencies: Vec::new(),
    }
}

#[test]
fn kind_and_format_registries_enforce_namespaces_duplicates_and_versions() {
    let mut kinds = AssetKindRegistry::new();
    assert!(matches!(
        kinds.register(AssetKindDescriptor::new("Invalid.Kind", 1)),
        Err(AssetError::InvalidKindId(_))
    ));
    assert!(matches!(
        kinds.register(AssetKindDescriptor::new("test.kind", 0)),
        Err(AssetError::InvalidAssetKind(_))
    ));
    assert_eq!(
        kinds
            .register(AssetKindDescriptor::new("resonate.texture", 1))
            .unwrap_err(),
        AssetError::ReservedNamespace("resonate.texture".to_string())
    );
    let descriptor = AssetKindDescriptor::new("test.texture", 2)
        .with_format("test.format.texture")
        .with_format("test.format.alt");
    kinds.register(descriptor.clone()).unwrap();
    assert!(matches!(
        kinds.register(descriptor),
        Err(AssetError::InvalidAssetKind(_))
    ));
    let stored = kinds.get("test.texture").unwrap();
    assert_eq!(stored.contract_version, 2);
    assert!(stored.supports_format("test.format.texture"));
    assert!(!stored.supports_format("test.format.other"));
    kinds
        .register_builtin(
            AssetKindDescriptor::new("resonate.texture", 1).with_format("resonate.png"),
        )
        .unwrap();
    assert_eq!(
        kinds
            .validate_record(&record(1, "test.unknown", "test.format.texture", 1))
            .unwrap_err(),
        AssetError::UnknownKind("test.unknown".to_string())
    );
    assert_eq!(
        kinds
            .validate_record(&record(2, "test.texture", "test.format.bad", 1))
            .unwrap_err(),
        AssetError::FormatNotSupportedByKind {
            kind: "test.texture".to_string(),
            format: "test.format.bad".to_string(),
        }
    );

    let mut formats = AssetFormatRegistry::new();
    assert!(matches!(
        formats.register(format_descriptor("", 1, PayloadContainer::Rasset)),
        Err(AssetError::InvalidKindId(_))
    ));
    assert!(matches!(
        formats.register(format_descriptor(
            "test.format",
            0,
            PayloadContainer::Rasset
        )),
        Err(AssetError::InvalidAssetFormat(_))
    ));
    assert_eq!(
        formats
            .register(format_descriptor(
                "resonate.png",
                1,
                PayloadContainer::SelfDescribing
            ))
            .unwrap_err(),
        AssetError::ReservedNamespace("resonate.png".to_string())
    );
    let format = format_descriptor("test.format.texture", 2, PayloadContainer::Rasset)
        .with_streaming(true)
        .with_random_access(true)
        .with_canonical_extension(".PNG")
        .with_extension(".png")
        .with_mime_type("image/png")
        .with_magic([0x89, b'P', b'N', b'G']);
    formats.register(format.clone()).unwrap();
    assert!(matches!(
        formats.register(format),
        Err(AssetError::InvalidAssetFormat(_))
    ));
    let stored = formats.get("test.format.texture").unwrap();
    assert_eq!(stored.format_version, 2);
    assert!(stored.supports_streaming && stored.supports_random_access);
    assert_eq!(stored.canonical_extension.as_deref(), Some("png"));
    assert!(stored.supports_extension("png"));
    assert_eq!(stored.mime_types(), ["image/png".to_string()]);
    assert!(stored.matches_magic(&[0x89, b'P', b'N', b'G', 0]));
    assert_eq!(
        formats
            .validate_record(&record(3, "test.texture", "test.format.texture", 1))
            .unwrap_err(),
        AssetError::UnsupportedFormatVersion {
            format: "test.format.texture".to_string(),
            expected: 2,
            actual: 1,
        }
    );
    assert_eq!(
        formats
            .validate_record(&record(4, "test.texture", "test.missing", 1))
            .unwrap_err(),
        AssetError::UnknownFormat("test.missing".to_string())
    );
    assert!(matches!(
        formats.register(
            format_descriptor("test.bad_ext", 1, PayloadContainer::Rasset)
                .with_canonical_extension("bad/ext")
        ),
        Err(AssetError::InvalidAssetFormat(_))
    ));

    let mut valid_catalog = AssetCatalog::new(1);
    valid_catalog.insert(record(1, "test.texture", "test.format.texture", 2));
    assert!(
        kinds
            .validate_catalog_with_formats(&valid_catalog, &formats)
            .is_ok()
    );
    let mut bad_catalog = AssetCatalog::new(1);
    bad_catalog.insert(record(2, "test.unknown", "test.format.texture", 2));
    let mut store = ContentStore::new()
        .with_kind_registry(kinds.clone())
        .with_format_registry(formats.clone());
    assert_eq!(
        store
            .mount(Arc::new(MemoryVolume::new()), Arc::new(bad_catalog), 0)
            .unwrap_err(),
        AssetError::UnknownKind("test.unknown".to_string())
    );
    let mut wrong_version = AssetCatalog::new(1);
    wrong_version.insert(record(3, "test.texture", "test.format.texture", 1));
    assert!(matches!(
        store.mount(Arc::new(MemoryVolume::new()), Arc::new(wrong_version), 0),
        Err(AssetError::UnsupportedFormatVersion { .. })
    ));
    let mount = store
        .mount(Arc::new(MemoryVolume::new()), Arc::new(valid_catalog), 0)
        .unwrap();
    assert_eq!(store.catalog_generation(mount), Some(1));
    let mut empty = kinds.clone();
    assert!(empty.unregister("test.texture").is_some());
    assert!(empty.unregister("resonate.texture").is_some());
    assert!(empty.is_empty());
    assert!(empty.unregister("test.texture").is_none());
}

#[test]
fn catalog_compatibility_and_generation_are_enforced_on_mount_and_replace() {
    let volume = || Arc::new(MemoryVolume::new()) as Arc<dyn resonate_assets::ContentVolume>;
    let mut store = ContentStore::new().with_compatibility(
        CatalogCompatibility::new(1)
            .with_engine_version("0.1.0")
            .with_target_platform("windows"),
    );
    assert!(matches!(
        store.mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                1,
                CatalogCompatibility::new(2)
            )),
            0
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    assert!(matches!(
        store.mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                1,
                CatalogCompatibility::new(1).with_engine_version("9.9.9")
            )),
            0
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    let mount = store
        .mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                1,
                CatalogCompatibility::new(1)
                    .with_engine_version("0.1.0")
                    .with_target_platform("any"),
            )),
            0,
        )
        .unwrap();
    assert_eq!(mount, MountId(1));
    assert_eq!(
        store
            .replace_catalog(mount, Arc::new(AssetCatalog::new(1)))
            .unwrap_err(),
        AssetError::CatalogGenerationNotMonotonic {
            current: 1,
            proposed: 1,
        }
    );
    let previous = store
        .replace_catalog(
            mount,
            Arc::new(AssetCatalog::with_compatibility(
                2,
                CatalogCompatibility::new(1).with_target_platform("windows"),
            )),
        )
        .unwrap()
        .unwrap();
    assert_eq!(previous.generation(), 1);
    assert_eq!(store.catalog_generation(mount), Some(2));
}

#[test]
fn format_registry_routes_rasset_self_describing_and_opaque_payloads() {
    let mut formats = AssetFormatRegistry::new();
    formats
        .register(format_descriptor("test.echo", 1, PayloadContainer::Rasset))
        .unwrap();
    formats
        .register(
            format_descriptor("test.native", 1, PayloadContainer::SelfDescribing)
                .with_extension("nat")
                .with_canonical_extension("nat")
                .with_magic(b"NATIVE!"),
        )
        .unwrap();
    formats
        .register(
            format_descriptor("test.raw", 1, PayloadContainer::Opaque)
                .with_canonical_extension("bin"),
        )
        .unwrap();

    let bytes = encode_rasset("test.echo", 1, b"hello").unwrap();
    let view = decode_rasset(&bytes).unwrap();
    assert_eq!(view.format_id, "test.echo");
    let decoded = formats.decode_rasset(&bytes).unwrap();
    assert_eq!(decoded.format_id, "test.echo");
    assert_eq!(decoded.format_version, 1);
    assert_eq!(decoded.payload_size, 5);
    assert_eq!(decoded.downcast_ref::<Vec<u8>>(), Some(&b"hello".to_vec()));
    assert_eq!(decoded.into_value::<Vec<u8>>().unwrap(), b"hello");

    let unknown = encode_rasset("test.unknown", 1, b"").unwrap();
    assert_eq!(
        formats.decode_rasset(&unknown).unwrap_err(),
        AssetError::UnknownFormat("test.unknown".to_string())
    );
    let wrong_version = encode_rasset("test.echo", 2, b"").unwrap();
    assert_eq!(
        formats.decode_rasset(&wrong_version).unwrap_err(),
        AssetError::UnsupportedFormatVersion {
            format: "test.echo".to_string(),
            expected: 1,
            actual: 2,
        }
    );

    let native = b"NATIVE!container-bytes".to_vec();
    assert_eq!(formats.detect(&native, None).unwrap().id, "test.native");
    assert_eq!(
        formats.detect(b"other", Some("nat")).unwrap().id,
        "test.native"
    );
    let decoded = formats
        .decode_self_describing("test.native", 1, &native)
        .unwrap();
    assert_eq!(decoded.container, PayloadContainer::SelfDescribing);
    assert_eq!(
        decoded.content_blake3,
        *ContentHash::hash(&native).as_bytes()
    );
    assert_eq!(decoded.into_value::<Vec<u8>>().unwrap(), native);

    let wrapped = encode_rasset("test.native", 1, &native).unwrap();
    assert_eq!(
        formats.decode_rasset(&wrapped).unwrap_err(),
        AssetError::ContainerMismatch {
            format_id: "test.native".to_string(),
            expected: PayloadContainer::SelfDescribing,
            actual: PayloadContainer::Rasset,
        }
    );
    assert_eq!(
        formats
            .decode_self_describing("test.echo", 1, b"raw")
            .unwrap_err(),
        AssetError::ContainerMismatch {
            format_id: "test.echo".to_string(),
            expected: PayloadContainer::Rasset,
            actual: PayloadContainer::SelfDescribing,
        }
    );
    let raw = formats
        .decode_opaque("test.raw", 1, b"opaque bytes")
        .unwrap();
    assert_eq!(raw.container, PayloadContainer::Opaque);
    assert_eq!(
        raw.into_value::<RawFile>().unwrap().as_slice(),
        b"opaque bytes"
    );
}

#[test]
fn content_store_decodes_with_kind_and_format_registries() {
    let mut kinds = AssetKindRegistry::new();
    kinds
        .register(
            AssetKindDescriptor::new("test.kind", 1)
                .with_format("test.format")
                .with_format("test.other"),
        )
        .unwrap();
    let mut formats = AssetFormatRegistry::new();
    formats
        .register(format_descriptor(
            "test.format",
            1,
            PayloadContainer::Rasset,
        ))
        .unwrap();

    let bytes = encode_rasset("test.format", 1, b"hello").unwrap();
    let hash = ContentHash::hash(&bytes);
    let mut volume = MemoryVolume::new();
    volume
        .insert(ChunkStore::locator_for(&hash), bytes.clone())
        .unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(7),
        kind: "test.kind".to_string(),
        format: "test.format".to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: bytes.len() as u64,
        dependencies: Vec::new(),
    });
    let mut store = ContentStore::new()
        .with_kind_registry(kinds.clone())
        .with_format_registry(formats.clone());
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let decoded = store.load_decoded_asset(AssetId(7)).unwrap();
    assert_eq!(decoded.kind_id, "test.kind");
    assert_eq!(decoded.format_id, "test.format");
    assert_eq!(decoded.format_version, 1);
    assert_eq!(decoded.into_value::<Vec<u8>>().unwrap(), b"hello");

    let loaded = LoadedAsset {
        record: AssetRecord {
            id: AssetId(7),
            kind: "test.kind".to_string(),
            format: "test.other".to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        bytes: bytes.clone(),
        mount_id: MountId(1),
        catalog_generation: 1,
    };
    assert_eq!(
        loaded.decode(&kinds, &formats).unwrap_err(),
        AssetError::UnknownFormat("test.other".to_string())
    );
    let loaded_mismatch = LoadedAsset {
        record: AssetRecord {
            id: AssetId(7),
            kind: "test.kind".to_string(),
            format: "test.format".to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        bytes: encode_rasset("test.echo", 1, b"hello").unwrap(),
        mount_id: MountId(1),
        catalog_generation: 1,
    };
    assert!(matches!(
        loaded_mismatch.decode_rasset(&kinds, &formats),
        Err(AssetError::AssetRecordMismatch(_))
    ));
    let decoded = store.load_decoded_asset(AssetId(7)).unwrap();
    assert!(matches!(
        decoded.into_value::<String>(),
        Err(AssetError::UnexpectedDecodedType { .. })
    ));
}

#[test]
fn asset_service_mounts_cas_and_materializes_opaque_files() {
    let mut kinds = AssetKindRegistry::new();
    let mut formats = AssetFormatRegistry::new();
    register_raw_file_types(&mut kinds, &mut formats).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let content_root = temp.path().join("content");
    let store = BlobStore::open(&content_root).unwrap();
    let bytes = b"arbitrary plugin payload".to_vec();
    let hash = store.write_chunk(&bytes).unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(42),
        kind: RAW_FILE_KIND.to_string(),
        format: RAW_FILE_FORMAT.to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: bytes.len() as u64,
        dependencies: Vec::new(),
    });
    let catalog_path = content_root.join("base.rscat");
    CatalogFile::from_catalog(&catalog)
        .write_to_path(&catalog_path)
        .unwrap();

    let material_root = temp.path().join("materialized");
    let mut service =
        AssetService::new(kinds, formats).with_materialize_root(material_root.clone());
    let mount = service.mount_content(&store, &catalog_path, 0).unwrap();
    assert_eq!(service.content_store().mount_count(), 1);
    assert_eq!(service.content_store().catalog_generation(mount), Some(1));
    assert_eq!(service.load_raw(AssetId(42)).unwrap().bytes, bytes);
    let decoded = service.load_decoded(AssetId(42)).unwrap();
    assert_eq!(decoded.kind_id, RAW_FILE_KIND);
    assert_eq!(decoded.format_id, RAW_FILE_FORMAT);
    assert_eq!(decoded.raw_file().unwrap().as_slice(), bytes.as_slice());

    let first = service.materialize(AssetId(42)).unwrap();
    assert_eq!(first.asset_id, AssetId(42));
    assert_eq!(first.format_id, RAW_FILE_FORMAT);
    assert_eq!(first.path.extension().unwrap(), "bin");
    assert_eq!(std::fs::read(&first.path).unwrap(), bytes);
    let second = service.materialize(AssetId(42)).unwrap();
    assert_eq!(first.path, second.path);
}
