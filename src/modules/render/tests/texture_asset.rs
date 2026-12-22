use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetFormatRegistry, AssetId, AssetKindRegistry, AssetRecord, ChunkStore,
    ContentHash, ContentStore, MemoryVolume, PayloadContainer, decode_rasset,
};
use resonate_render::image::{COOKED_PNG_FORMAT, COOKED_PNG_KIND};
use resonate_render::texture::{
    COOKED_TEXTURE_KIND, COOKED_TEXTURE_RAW_FORMAT, COOKED_TEXTURE_RAW_FORMAT_VERSION, RawTexture,
    RawTextureFormat, parse_raw_texture_source_parts, raw_texture_format_descriptor,
    read_raw_texture_source,
};

fn sample_pixels() -> Vec<u8> {
    vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ]
}

#[test]
fn raw_texture_payload_and_rasset_round_trip() {
    let texture = RawTexture::new(2, 2, RawTextureFormat::Rgba8Unorm, sample_pixels()).unwrap();
    let payload = texture.to_payload().unwrap();
    assert_eq!(&payload[..8], b"RTEX\0\0\0\0");
    assert_eq!(RawTexture::from_payload(&payload).unwrap(), texture);

    let bytes = texture.to_bytes().unwrap();
    let view = decode_rasset(&bytes).unwrap();
    assert_eq!(view.format_id, COOKED_TEXTURE_RAW_FORMAT);
    assert_eq!(view.format_version, COOKED_TEXTURE_RAW_FORMAT_VERSION);
    assert_eq!(RawTexture::from_bytes(&bytes).unwrap(), texture);
    assert_eq!(texture.content_hash().unwrap().len(), 64);

    let mut bad_magic = payload.clone();
    bad_magic[0] = b'X';
    assert!(RawTexture::from_payload(&bad_magic).is_err());

    let mut truncated = payload.clone();
    truncated.pop();
    assert!(RawTexture::from_payload(&truncated).is_err());

    let mut bad_format = payload.clone();
    bad_format[16..20].copy_from_slice(&99u32.to_le_bytes());
    assert!(RawTexture::from_payload(&bad_format).is_err());

    assert!(RawTexture::new(0, 2, RawTextureFormat::Rgba8Unorm, vec![]).is_err());
    assert!(RawTexture::new(2, 2, RawTextureFormat::Rgba8Unorm, vec![0; 15]).is_err());
    assert!(
        RawTextureFormat::parse("rgba8unorm-srgb").unwrap() == RawTextureFormat::Rgba8UnormSrgb
    );
    assert!(RawTextureFormat::parse("bgra8").is_err());
}

#[test]
fn raw_texture_source_reads_sibling_pixel_file() {
    let temp = tempfile::tempdir().unwrap();
    let pixels_path = temp.path().join("pixels.rgba");
    std::fs::write(&pixels_path, sample_pixels()).unwrap();
    let source_path = temp.path().join("sample.texture.json");
    std::fs::write(
        &source_path,
        r#"{
            "width": 2,
            "height": 2,
            "format": "rgba8unorm",
            "pixels": "pixels.rgba"
        }"#,
    )
    .unwrap();
    let texture = read_raw_texture_source(&source_path).unwrap();
    assert_eq!(texture.width, 2);
    assert_eq!(texture.height, 2);
    assert_eq!(texture.format, RawTextureFormat::Rgba8Unorm);
    assert_eq!(texture.pixels, sample_pixels());

    let parts = parse_raw_texture_source_parts(
        r#"{"width":1,"height":1,"format":"rgba8unorm-srgb","pixels":"unused"}"#,
        &[10, 20, 30, 255],
    )
    .unwrap();
    assert_eq!(parts.format, RawTextureFormat::Rgba8UnormSrgb);
    assert_eq!(parts.format.as_str(), "rgba8unorm-srgb");

    let escape_path = temp.path().join("escape.texture.json");
    std::fs::write(
        &escape_path,
        r#"{"width":1,"height":1,"format":"rgba8unorm","pixels":"../pixels.rgba"}"#,
    )
    .unwrap();
    assert!(read_raw_texture_source(&escape_path).is_err());
}

#[test]
fn texture_kind_accepts_png_and_raw_formats_through_content_store() {
    let texture = RawTexture::new(2, 2, RawTextureFormat::Rgba8Unorm, sample_pixels()).unwrap();
    let bytes = texture.to_bytes().unwrap();
    let hash = ContentHash::hash(&bytes);
    let mut volume = MemoryVolume::new();
    volume
        .insert(ChunkStore::locator_for(&hash), bytes.clone())
        .unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(21),
        kind: COOKED_TEXTURE_KIND.to_string(),
        format: COOKED_TEXTURE_RAW_FORMAT.to_string(),
        format_version: COOKED_TEXTURE_RAW_FORMAT_VERSION,
        chunks: vec![hash],
        size_hint: bytes.len() as u64,
        dependencies: vec![],
    });

    let mut kinds = AssetKindRegistry::new();
    let mut formats = AssetFormatRegistry::new();
    resonate_render::register_builtin_asset_types(&mut kinds, &mut formats).unwrap();
    assert_eq!(COOKED_PNG_KIND, COOKED_TEXTURE_KIND);
    let kind = kinds.get(COOKED_TEXTURE_KIND).unwrap();
    assert!(kind.formats().contains(&COOKED_PNG_FORMAT.to_string()));
    assert!(
        kind.formats()
            .contains(&COOKED_TEXTURE_RAW_FORMAT.to_string())
    );
    let descriptor = raw_texture_format_descriptor();
    assert_eq!(descriptor.container(), PayloadContainer::Rasset);
    assert_eq!(descriptor.canonical_extension.as_deref(), Some("rasset"));
    let decoded_format = formats.decode_rasset(&bytes).unwrap();
    assert_eq!(decoded_format.format_id, COOKED_TEXTURE_RAW_FORMAT);
    assert_eq!(
        decoded_format.format_version,
        COOKED_TEXTURE_RAW_FORMAT_VERSION
    );
    assert_eq!(
        decoded_format.downcast_ref::<RawTexture>().unwrap(),
        &texture
    );

    let mut store = ContentStore::new()
        .with_kind_registry(kinds)
        .with_format_registry(formats);
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let decoded = store.load_decoded_asset(AssetId(21)).unwrap();
    assert_eq!(decoded.kind_id, COOKED_TEXTURE_KIND);
    assert_eq!(decoded.format_id, COOKED_TEXTURE_RAW_FORMAT);
    assert_eq!(decoded.container, PayloadContainer::Rasset);
    let decoded_texture = decoded.downcast_ref::<RawTexture>().unwrap();
    assert_eq!(decoded_texture, &texture);
}
