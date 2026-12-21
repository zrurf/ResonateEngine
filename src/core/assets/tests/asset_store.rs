use std::sync::Arc;

use resonate_assets::{
    AssetError, ChunkStore, ContentHash, ContentVolume, MemoryVolume, RawVolume, validate_locator,
};

#[test]
fn content_hash_roundtrips_hex_and_rejects_invalid_input() {
    let hash = ContentHash::hash(b"resonate");
    let hex = hash.to_hex();
    assert_eq!(hex.len(), 64);
    assert_eq!(ContentHash::from_hex(&hex).unwrap(), hash);
    assert_eq!(hash.to_string(), hex);
    assert_eq!(hex.parse::<ContentHash>().unwrap(), hash);
    assert_eq!(hash.as_bytes().len(), 32);
    assert_ne!(hash, ContentHash::hash(b"resonate!"));
    assert!(matches!(
        ContentHash::from_hex("abcd"),
        Err(AssetError::InvalidHash(_))
    ));
    assert!(matches!(
        ContentHash::from_hex(&"z".repeat(64)),
        Err(AssetError::InvalidHash(_))
    ));
    let bytes = *hash.as_bytes();
    assert_eq!(ContentHash::from_bytes(bytes), hash);
}

#[test]
fn memory_volume_reads_ranges_and_validates_locators() {
    let mut volume = MemoryVolume::new();
    volume
        .insert("meshes/hero.bin", b"0123456789".to_vec())
        .unwrap();
    assert!(volume.contains("meshes/hero.bin").unwrap());
    assert!(!volume.contains("meshes/missing.bin").unwrap());
    assert_eq!(volume.size("meshes/hero.bin").unwrap(), 10);
    assert_eq!(volume.read_range("meshes/hero.bin", 3, 4).unwrap(), b"3456");
    assert_eq!(volume.read_all("meshes/hero.bin").unwrap(), b"0123456789");
    assert_eq!(volume.read_range("meshes/hero.bin", 10, 0).unwrap(), b"");
    assert!(matches!(
        volume.read_range("meshes/hero.bin", 8, 4),
        Err(AssetError::OutOfBounds { .. })
    ));
    assert!(matches!(
        volume.size("meshes/missing.bin"),
        Err(AssetError::NotFound(_))
    ));

    for locator in [
        "",
        "/absolute",
        "trailing/",
        "a//b",
        "a/./b",
        "a/../b",
        "a\\b",
        "c:/drive",
    ] {
        assert!(
            matches!(
                validate_locator(locator),
                Err(AssetError::InvalidLocator(_))
            ),
            "locator should be rejected: {locator:?}"
        );
    }
}

#[test]
fn raw_volume_reads_files_and_rejects_escape_locators() {
    let directory = tempfile::tempdir().unwrap();
    let nested = directory.path().join("textures");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("wall.bin"), b"abcdefghij").unwrap();
    let volume = RawVolume::new(directory.path());
    assert!(volume.capabilities().random_access);
    assert!(volume.capabilities().streaming);
    assert!(!volume.capabilities().writable);
    assert!(volume.contains("textures/wall.bin").unwrap());
    assert!(!volume.contains("textures/none.bin").unwrap());
    assert_eq!(volume.size("textures/wall.bin").unwrap(), 10);
    assert_eq!(
        volume.read_range("textures/wall.bin", 2, 5).unwrap(),
        b"cdefg"
    );
    assert_eq!(volume.read_all("textures/wall.bin").unwrap(), b"abcdefghij");
    assert!(matches!(
        volume.read_range("textures/wall.bin", 5, 6),
        Err(AssetError::OutOfBounds { .. })
    ));
    assert!(matches!(
        volume.size("textures/none.bin"),
        Err(AssetError::NotFound(_))
    ));
    for locator in [
        "../outside",
        "/etc/passwd",
        "textures/../wall.bin",
        "textures\\wall.bin",
    ] {
        assert!(matches!(
            volume.read_all(locator),
            Err(AssetError::InvalidLocator(_))
        ));
    }
}

#[test]
fn chunk_store_verifies_hashes_and_reads_ranges() {
    let payload = b"content-addressed chunk payload".to_vec();
    let hash = ContentHash::hash(&payload);
    let locator = ChunkStore::locator_for(&hash);
    assert!(locator.starts_with("chunks/"));
    let mut volume = MemoryVolume::new();
    volume.insert(locator.clone(), payload.clone()).unwrap();
    let store = ChunkStore::new(Arc::new(volume));
    assert!(store.contains(&hash).unwrap());
    assert_eq!(store.read_chunk(&hash).unwrap(), payload);
    assert_eq!(store.read_chunk_range(&hash, 8, 7).unwrap(), b"address");
    assert!(matches!(
        store.read_chunk_range(&hash, 20, 100),
        Err(AssetError::OutOfBounds { .. })
    ));

    let missing = ContentHash::hash(b"missing chunk");
    assert!(!store.contains(&missing).unwrap());
    assert!(matches!(
        store.read_chunk(&missing),
        Err(AssetError::NotFound(_))
    ));

    let mut tampered = MemoryVolume::new();
    let tampered_locator = ChunkStore::locator_for(&hash);
    tampered
        .insert(tampered_locator, b"tampered".to_vec())
        .unwrap();
    let tampered_store = ChunkStore::new(Arc::new(tampered));
    assert!(matches!(
        tampered_store.read_chunk(&hash),
        Err(AssetError::HashMismatch { expected, .. }) if expected == hash
    ));

    let directory = tempfile::tempdir().unwrap();
    let chunk_path = directory.path().join(&locator);
    std::fs::create_dir_all(chunk_path.parent().unwrap()).unwrap();
    std::fs::write(&chunk_path, &payload).unwrap();
    let raw_store = ChunkStore::new(Arc::new(RawVolume::new(directory.path())));
    assert_eq!(raw_store.read_chunk(&hash).unwrap(), payload);
}
