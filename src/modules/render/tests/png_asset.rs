use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetFormatRegistry, AssetId, AssetKindRegistry, AssetRecord, ChunkStore,
    ContentHash, ContentStore, MemoryVolume, PayloadContainer, encode_rasset,
};
use resonate_render::image::{
    COOKED_PNG_FORMAT, COOKED_PNG_FORMAT_VERSION, COOKED_PNG_KIND, PngColorType, PngError,
    PngImage, register_png_format, register_png_kind,
};

fn sample_png() -> Vec<u8> {
    const HEX: &str = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082";
    (0..HEX.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
        .collect()
}

#[test]
fn png_decoder_validates_self_describing_container_metadata() {
    let bytes = sample_png();
    let image = PngImage::from_bytes(&bytes).unwrap();
    assert_eq!(image.width, 1);
    assert_eq!(image.height, 1);
    assert_eq!(image.bit_depth, 8);
    assert_eq!(image.color_type, PngColorType::Rgba);
    assert!(!image.interlaced);
    assert_eq!(image.to_bytes().unwrap(), bytes);

    let mut bad_signature = bytes.clone();
    bad_signature[1] = b'X';
    assert!(matches!(
        PngImage::from_bytes(&bad_signature),
        Err(PngError::Invalid(message)) if message.contains("signature")
    ));

    let mut bad_crc = bytes.clone();
    let idat_offset = 8 + 12 + 13;
    bad_crc[idat_offset + 8 + 4] ^= 0xFF;
    assert!(matches!(
        PngImage::from_bytes(&bad_crc),
        Err(PngError::Invalid(message)) if message.contains("CRC")
    ));

    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(
        PngImage::from_bytes(&trailing),
        Err(PngError::Invalid(message)) if message.contains("trailing")
    ));
    assert!(PngImage::from_bytes(&bytes[..bytes.len() - 1]).is_err());

    let mut bad_color = bytes.clone();
    // IHDR data starts at offset 16; color type is data byte 9.
    bad_color[16 + 9] = 1;
    // Repair IHDR CRC so only color-type validation triggers.
    let crc = crc32(&bad_color[12..16 + 13]);
    bad_color[16 + 13..16 + 17].copy_from_slice(&crc.to_be_bytes());
    assert!(matches!(
        PngImage::from_bytes(&bad_color),
        Err(PngError::Invalid(message)) if message.contains("color type")
    ));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn png_kind_is_self_describing_and_decodes_via_content_store() {
    let bytes = sample_png();
    let hash = ContentHash::hash(&bytes);
    let locator = ChunkStore::locator_for(&hash);
    let mut volume = MemoryVolume::new();
    volume.insert(locator, bytes.clone()).unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(9),
        kind: COOKED_PNG_KIND.to_string(),
        format: COOKED_PNG_FORMAT.to_string(),
        format_version: COOKED_PNG_FORMAT_VERSION,
        chunks: vec![hash],
        size_hint: bytes.len() as u64,
        dependencies: vec![],
    });
    let mut kinds = AssetKindRegistry::new();
    let mut formats = AssetFormatRegistry::new();
    register_png_kind(&mut kinds).unwrap();
    register_png_kind(&mut kinds).unwrap_err();
    register_png_format(&mut formats).unwrap();
    register_png_format(&mut formats).unwrap_err();
    let descriptor = formats.get(COOKED_PNG_FORMAT).unwrap();
    assert_eq!(descriptor.container(), PayloadContainer::SelfDescribing);
    assert!(descriptor.supports_streaming);
    assert!(descriptor.supports_random_access);
    assert_eq!(descriptor.canonical_extension.as_deref(), Some("png"));
    assert!(descriptor.matches_magic(&bytes));
    let mut store = ContentStore::new()
        .with_kind_registry(kinds)
        .with_format_registry(formats);
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let decoded = store.load_decoded_asset(AssetId(9)).unwrap();
    assert_eq!(decoded.kind_id, COOKED_PNG_KIND);
    assert_eq!(decoded.format_id, COOKED_PNG_FORMAT);
    assert_eq!(decoded.container, PayloadContainer::SelfDescribing);
    assert_eq!(decoded.payload_size, bytes.len());
    let image = decoded.downcast_ref::<PngImage>().unwrap();
    assert_eq!(image.bytes, bytes);

    let wrapped = encode_rasset(COOKED_PNG_FORMAT, COOKED_PNG_FORMAT_VERSION, &bytes).unwrap();
    let mut wrapped_volume = MemoryVolume::new();
    let wrapped_hash = ContentHash::hash(&wrapped);
    wrapped_volume
        .insert(ChunkStore::locator_for(&wrapped_hash), wrapped)
        .unwrap();
    let mut wrapped_catalog = AssetCatalog::new(1);
    wrapped_catalog.insert(AssetRecord {
        id: AssetId(10),
        kind: COOKED_PNG_KIND.to_string(),
        format: COOKED_PNG_FORMAT.to_string(),
        format_version: COOKED_PNG_FORMAT_VERSION,
        chunks: vec![wrapped_hash],
        size_hint: 0,
        dependencies: vec![],
    });
    store
        .mount(Arc::new(wrapped_volume), Arc::new(wrapped_catalog), 0)
        .unwrap();
    assert!(store.load_decoded_asset(AssetId(10)).is_err());
}
