use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetError, AssetId, AssetKindDescriptor, AssetKindRegistry, AssetRecord,
    CatalogCompatibility, ContentHash, ContentStore, MemoryVolume, MountId,
};

fn record(id: u64, kind: u64, format_version: u32) -> AssetRecord {
    AssetRecord {
        id: AssetId(id),
        kind,
        format_version,
        chunks: vec![ContentHash::hash(b"data")],
        size_hint: 4,
        dependencies: Vec::new(),
    }
}

#[test]
fn kind_registry_validates_registration_records_and_catalog_mounts() {
    let mut registry = AssetKindRegistry::new();
    assert!(matches!(
        registry.register(AssetKindDescriptor::new(7, "", 1)),
        Err(AssetError::InvalidAssetKind(_))
    ));
    assert!(matches!(
        registry.register(AssetKindDescriptor::new(7, "texture", 0)),
        Err(AssetError::InvalidAssetKind(_))
    ));
    let descriptor = AssetKindDescriptor::new(7, "texture", 2)
        .with_streaming(true)
        .with_random_access(true);
    registry.register(descriptor.clone()).unwrap();
    assert!(matches!(
        registry.register(descriptor),
        Err(AssetError::InvalidAssetKind(_))
    ));
    let stored = registry.get(7).unwrap();
    assert_eq!(stored.name, "texture");
    assert_eq!(stored.format_version, 2);
    assert!(stored.supports_streaming && stored.supports_random_access);
    assert!(registry.contains(7));
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.kinds().count(), 1);

    assert!(registry.validate_record(&record(1, 7, 2)).is_ok());
    assert_eq!(
        registry.validate_record(&record(2, 99, 1)).unwrap_err(),
        AssetError::UnknownKind(99)
    );
    assert_eq!(
        registry.validate_record(&record(3, 7, 1)).unwrap_err(),
        AssetError::UnsupportedFormatVersion {
            kind: 7,
            expected: 2,
            actual: 1,
        }
    );

    let mut valid_catalog = AssetCatalog::new(1);
    valid_catalog.insert(record(1, 7, 2));
    assert!(registry.validate_catalog(&valid_catalog).is_ok());
    let mut bad_kind_catalog = AssetCatalog::new(1);
    bad_kind_catalog.insert(record(2, 99, 1));
    assert_eq!(
        registry.validate_catalog(&bad_kind_catalog).unwrap_err(),
        AssetError::UnknownKind(99)
    );

    let mut store = ContentStore::new().with_kind_registry(registry.clone());
    assert_eq!(
        store
            .mount(Arc::new(MemoryVolume::new()), Arc::new(bad_kind_catalog), 0,)
            .unwrap_err(),
        AssetError::UnknownKind(99)
    );
    let mut bad_version_catalog = AssetCatalog::new(1);
    bad_version_catalog.insert(record(3, 7, 1));
    assert_eq!(
        store
            .mount(
                Arc::new(MemoryVolume::new()),
                Arc::new(bad_version_catalog),
                0,
            )
            .unwrap_err(),
        AssetError::UnsupportedFormatVersion {
            kind: 7,
            expected: 2,
            actual: 1,
        }
    );
    assert_eq!(store.mount_count(), 0);
    let mount = store
        .mount(Arc::new(MemoryVolume::new()), Arc::new(valid_catalog), 0)
        .unwrap();
    assert_eq!(store.catalog_generation(mount), Some(1));

    let mut empty_registry = registry.clone();
    assert!(empty_registry.unregister(7).is_some());
    assert!(empty_registry.is_empty());
    assert!(empty_registry.unregister(7).is_none());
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
                CatalogCompatibility::new(2),
            )),
            0,
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    assert!(matches!(
        store.mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                1,
                CatalogCompatibility::new(1).with_engine_version("9.9.9"),
            )),
            0,
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    assert!(matches!(
        store.mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                1,
                CatalogCompatibility::new(1).with_target_platform("android"),
            )),
            0,
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    assert_eq!(store.mount_count(), 0);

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
    assert_eq!(
        store
            .replace_catalog(mount, Arc::new(AssetCatalog::new(0)))
            .unwrap_err(),
        AssetError::CatalogGenerationNotMonotonic {
            current: 1,
            proposed: 0,
        }
    );
    assert!(matches!(
        store.replace_catalog(
            mount,
            Arc::new(AssetCatalog::with_compatibility(
                2,
                CatalogCompatibility::new(1).with_target_platform("android"),
            )),
        ),
        Err(AssetError::CatalogIncompatible(_))
    ));
    assert_eq!(store.catalog_generation(mount), Some(1));
    assert!(
        store
            .replace_catalog(MountId(99), Arc::new(AssetCatalog::new(2)))
            .unwrap()
            .is_none()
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

    let mut lenient = ContentStore::new();
    lenient
        .mount(
            volume(),
            Arc::new(AssetCatalog::with_compatibility(
                5,
                CatalogCompatibility::new(1)
                    .with_engine_version("9.9.9")
                    .with_target_platform("android"),
            )),
            0,
        )
        .unwrap();
}
