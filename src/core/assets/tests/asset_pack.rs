use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetError, AssetId, AssetRecord, ChunkStore, ContentHash, ContentStore,
    ContentVolume, Pack, PackBuilder, PackManifest,
};
use tempfile::NamedTempFile;

type TestChunk = (String, &'static [u8], ContentHash);

fn chunk_data() -> Vec<TestChunk> {
    let first: &'static [u8] = b"alpha-chunk-payload";
    let second: &'static [u8] = b"beta-chunk-payload-with-more-bytes";
    let third: &'static [u8] = b"gamma";
    [
        (
            ChunkStore::locator_for(&ContentHash::hash(first)),
            first,
            ContentHash::hash(first),
        ),
        (
            ChunkStore::locator_for(&ContentHash::hash(second)),
            second,
            ContentHash::hash(second),
        ),
        (
            ChunkStore::locator_for(&ContentHash::hash(third)),
            third,
            ContentHash::hash(third),
        ),
    ]
    .into_iter()
    .collect()
}

fn build_pack() -> (Vec<u8>, Vec<TestChunk>) {
    let manifest = PackManifest::new("base", "com.example.base", "1.2.3")
        .with_tag("z", "last")
        .with_tag("a", "first");
    let chunks = chunk_data();
    let mut builder = PackBuilder::new(manifest);
    for (locator, bytes, _) in chunks.iter().rev() {
        builder.add_chunk(locator.clone(), bytes.to_vec()).unwrap();
    }
    (builder.to_bytes().unwrap(), chunks)
}

#[test]
fn pack_builder_output_is_deterministic_and_ordered() {
    let (first, _) = build_pack();
    let (second, _) = build_pack();
    assert_eq!(first, second);

    let manifest = PackManifest::new("base", "com.example.base", "1.2.3")
        .with_tag("a", "first")
        .with_tag("z", "last");
    let chunks = chunk_data();
    let mut builder = PackBuilder::new(manifest);
    for (locator, bytes, _) in &chunks {
        builder.add_chunk(locator.clone(), bytes.to_vec()).unwrap();
    }
    assert_eq!(first, builder.to_bytes().unwrap());
    assert_eq!(builder.chunk_count(), 3);
}

#[test]
fn opened_pack_serves_volume_reads_and_mounts_in_content_store() {
    let (bytes, chunks) = build_pack();
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes).unwrap();
    let pack = Arc::new(Pack::open(file.path()).unwrap());
    assert_eq!(pack.manifest().pack_type, "base");
    assert_eq!(pack.manifest().id, "com.example.base");
    assert_eq!(pack.manifest().version, "1.2.3");
    assert_eq!(pack.manifest().tags["a"], "first");
    assert_eq!(pack.chunk_count(), 3);
    assert_eq!(pack.locators().count(), 3);
    assert_eq!(pack.file_length(), bytes.len() as u64);
    assert_eq!(
        pack.capabilities(),
        resonate_assets::VolumeCapabilities {
            random_access: true,
            streaming: false,
            writable: false,
        }
    );

    for (locator, expected, hash) in &chunks {
        assert!(pack.contains(locator).unwrap());
        assert_eq!(pack.size(locator).unwrap(), expected.len() as u64);
        assert_eq!(pack.read_all(locator).unwrap(), *expected);
        let range_len = expected.len().saturating_sub(2).min(5);
        let range = pack.read_range(locator, 2, range_len).unwrap();
        assert_eq!(range, expected[2..2 + range_len]);
        assert_eq!(pack.verify_chunk(locator).unwrap(), *hash);
    }
    let missing = ChunkStore::locator_for(&ContentHash::hash(b"missing"));
    assert!(matches!(
        pack.read_all(&missing),
        Err(AssetError::NotFound(_))
    ));

    let chunk_store = ChunkStore::new(pack.clone());
    let record = AssetRecord {
        id: AssetId(1),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: chunks.iter().map(|(_, _, hash)| *hash).collect(),
        size_hint: chunks.iter().map(|(_, bytes, _)| bytes.len() as u64).sum(),
        dependencies: Vec::new(),
    };
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(record);
    let mut store = ContentStore::new();
    store.mount(pack, Arc::new(catalog), 0).unwrap();
    let loaded = store.load_asset(AssetId(1)).unwrap();
    assert_eq!(
        loaded.bytes,
        b"alpha-chunk-payloadbeta-chunk-payload-with-more-bytesgamma"
    );
    assert!(chunk_store.read_chunk(&chunks[0].2).is_ok());
}

#[test]
fn corrupted_manifest_truncation_and_bad_magic_are_rejected() {
    let (bytes, _) = build_pack();

    let file = NamedTempFile::new().unwrap();
    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    std::fs::write(file.path(), &bad_magic).unwrap();
    assert!(matches!(
        Pack::open(file.path()),
        Err(AssetError::InvalidPack(_))
    ));

    let file = NamedTempFile::new().unwrap();
    let mut corrupted_manifest = bytes.clone();
    let manifest_offset = 96;
    corrupted_manifest[manifest_offset + 4] ^= 0x01;
    std::fs::write(file.path(), &corrupted_manifest).unwrap();
    let error = Pack::open(file.path()).unwrap_err();
    assert!(error.to_string().contains("manifest hash mismatch"));

    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes[..bytes.len() - 1]).unwrap();
    assert!(matches!(
        Pack::open(file.path()),
        Err(AssetError::InvalidPack(_))
    ));

    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes[..32]).unwrap();
    assert!(matches!(
        Pack::open(file.path()),
        Err(AssetError::InvalidPack(_))
    ));
}

#[test]
fn tampered_chunk_payload_fails_hash_verification() {
    let (bytes, chunks) = build_pack();
    let mut tampered = bytes.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &tampered).unwrap();
    let pack = Pack::open(file.path()).unwrap();
    assert!(matches!(
        pack.verify_all(),
        Err(AssetError::HashMismatch { .. })
    ));
    let target = chunks
        .iter()
        .find(|(locator, _, _)| {
            matches!(
                pack.verify_chunk(locator),
                Err(AssetError::HashMismatch { .. })
            )
        })
        .expect("one chunk payload was modified");
    let chunk_store = ChunkStore::new(Arc::new(pack));
    assert!(matches!(
        chunk_store.read_chunk(&target.2),
        Err(AssetError::HashMismatch { .. })
    ));
}

#[test]
fn pack_builder_rejects_duplicate_and_invalid_locators() {
    let mut builder = PackBuilder::new(PackManifest::new("mod", "mod.test", "0.1.0"));
    builder.add_chunk("chunks/aa/data", vec![1, 2, 3]).unwrap();
    let duplicate = builder.add_chunk("chunks/aa/data", vec![4, 5]).unwrap_err();
    assert!(matches!(duplicate, AssetError::InvalidPack(_)));
    let invalid = builder.add_chunk("../escape", vec![1]).unwrap_err();
    assert!(matches!(invalid, AssetError::InvalidLocator(_)));

    let empty = PackBuilder::new(PackManifest::new("base", "empty", "0"))
        .to_bytes()
        .unwrap();
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), empty).unwrap();
    let pack = Pack::open(file.path()).unwrap();
    assert_eq!(pack.chunk_count(), 0);
    assert_eq!(pack.locators().count(), 0);
}

#[test]
fn pack_builder_deduplicates_identical_payloads_and_verifies_all() {
    let manifest = PackManifest::new("base", "com.example.dedup", "1.0.0");
    let mut builder = PackBuilder::new(manifest.clone());
    builder
        .add_chunk("chunks/aa/first", b"shared-payload".to_vec())
        .unwrap();
    builder
        .add_chunk("chunks/bb/second", b"shared-payload".to_vec())
        .unwrap();
    builder
        .add_chunk("chunks/cc/third", b"unique-payload".to_vec())
        .unwrap();
    assert_eq!(builder.chunk_count(), 3);
    let bytes = builder.to_bytes().unwrap();
    assert_eq!(bytes, builder.to_bytes().unwrap());

    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes).unwrap();
    let pack = Pack::open(file.path()).unwrap();
    assert_eq!(pack.chunk_count(), 3);
    assert_eq!(pack.payload_count(), 2);
    assert_eq!(pack.read_all("chunks/aa/first").unwrap(), b"shared-payload");
    assert_eq!(
        pack.read_all("chunks/bb/second").unwrap(),
        b"shared-payload"
    );
    assert_eq!(pack.read_all("chunks/cc/third").unwrap(), b"unique-payload");
    pack.verify_all().unwrap();
    assert_eq!(
        pack.verify_chunk("chunks/aa/first").unwrap(),
        pack.verify_chunk("chunks/bb/second").unwrap()
    );
}

fn index_entry_offset_fields(bytes: &[u8]) -> Vec<usize> {
    let index_offset = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let count =
        u32::from_le_bytes(bytes[index_offset..index_offset + 4].try_into().unwrap()) as usize;
    let mut cursor = index_offset + 4;
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        let locator_len =
            u16::from_le_bytes(bytes[cursor..cursor + 2].try_into().unwrap()) as usize;
        cursor += 2 + locator_len + 32;
        fields.push(cursor);
        cursor += 16;
    }
    fields
}

#[test]
fn pack_open_rejects_overlapping_payload_ranges_and_hash_conflicts() {
    let manifest = PackManifest::new("base", "com.example.overlap", "1.0.0");
    let mut builder = PackBuilder::new(manifest);
    builder
        .add_chunk("chunks/aa/first", b"first-payload".to_vec())
        .unwrap();
    builder
        .add_chunk("chunks/bb/second", b"second-payload".to_vec())
        .unwrap();
    let bytes = builder.to_bytes().unwrap();
    let fields = index_entry_offset_fields(&bytes);
    assert_eq!(fields.len(), 2);

    let mut hash_conflict = bytes.clone();
    let first_range = hash_conflict[fields[0]..fields[0] + 16].to_vec();
    hash_conflict[fields[1]..fields[1] + 16].copy_from_slice(&first_range);
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &hash_conflict).unwrap();
    let error = Pack::open(file.path()).unwrap_err();
    assert!(
        error.to_string().contains("disagree on content hash"),
        "unexpected error: {error}"
    );

    let mut overlapping = bytes.clone();
    let first_offset =
        u64::from_le_bytes(overlapping[fields[0]..fields[0] + 8].try_into().unwrap());
    let first_length = u64::from_le_bytes(
        overlapping[fields[0] + 8..fields[0] + 16]
            .try_into()
            .unwrap(),
    );
    overlapping[fields[1]..fields[1] + 8].copy_from_slice(&(first_offset + 1).to_le_bytes());
    overlapping[fields[1] + 8..fields[1] + 16].copy_from_slice(&(first_length - 1).to_le_bytes());
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &overlapping).unwrap();
    let error = Pack::open(file.path()).unwrap_err();
    assert!(
        error.to_string().contains("payload ranges overlap"),
        "unexpected error: {error}"
    );
}
