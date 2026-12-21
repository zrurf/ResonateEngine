use resonate_assets::{AssetError, AssetGuid, AssetHandleTable, AssetId, AssetUri};
use resonate_schemas::AssetHandle;

const GUID_TEXT: &str = "00112233-4455-6677-8899-aabbccddeeff";

#[test]
fn asset_guid_parses_canonicalizes_and_rejects_bad_shapes() {
    let guid = AssetGuid::parse(GUID_TEXT).unwrap();
    assert_eq!(guid.to_uuid_string(), GUID_TEXT);
    assert_eq!(guid.to_string(), GUID_TEXT);
    let upper = AssetGuid::parse(&GUID_TEXT.to_uppercase()).unwrap();
    assert_eq!(upper, guid);
    assert_eq!(guid.as_u128(), 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
    assert_eq!(guid.hi(), 0x0011_2233_4455_6677);
    assert_eq!(guid.lo(), 0x8899_aabb_ccdd_eeff);
    assert_eq!(AssetGuid::from_parts(guid.hi(), guid.lo()), guid);
    assert_eq!(AssetGuid::from_u128(guid.as_u128()), guid);
    assert_eq!(u128::from(guid), 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
    let bytes = guid.to_be_bytes();
    assert_eq!(&bytes[..4], &[0x00, 0x11, 0x22, 0x33]);
    assert_eq!(AssetGuid::from_be_bytes(bytes), guid);
    assert_eq!(AssetGuid::from(guid.as_u128()), guid);
    for invalid in [
        "",
        "00112233445566778899aabbccddeeff",
        "00112233-4455-6677-8899-aabbccddeef",
        "00112233-4455-6677-8899-aabbccddeefg",
        "{00112233-4455-6677-8899-aabbccddeeff}",
    ] {
        assert!(
            matches!(
                AssetGuid::parse(invalid),
                Err(AssetError::InvalidAssetGuid(_))
            ),
            "guid should fail: {invalid:?}"
        );
    }
}

#[test]
fn asset_uri_normalizes_selectors_and_fragment() {
    let text = format!("res://{GUID_TEXT}?quality=high&lang=zh#mesh/main");
    let uri = AssetUri::parse(&text).unwrap();
    assert_eq!(uri.guid(), AssetGuid::parse(GUID_TEXT).unwrap());
    assert_eq!(uri.selector("quality"), Some("high"));
    assert_eq!(uri.selector("lang"), Some("zh"));
    assert_eq!(uri.subresource(), Some("mesh/main"));
    let canonical = uri.to_string();
    assert_eq!(
        canonical,
        format!("res://{GUID_TEXT}?lang=zh&quality=high#mesh%2Fmain")
    );
    assert_eq!(AssetUri::parse(&canonical).unwrap(), uri);
    assert_eq!(
        AssetUri::parse(&format!("res://{GUID_TEXT}?lang=zh&quality=high#mesh/main"))
            .unwrap()
            .normalized_hash(),
        uri.normalized_hash()
    );
    let other =
        AssetUri::parse(&format!("res://{GUID_TEXT}?lang=en&quality=high#mesh/main")).unwrap();
    assert_ne!(other.normalized_hash(), uri.normalized_hash());

    let built = AssetUri::new(uri.guid())
        .with_selector("lang", "zh")
        .with_selector("quality", "high")
        .with_subresource("mesh/main");
    assert_eq!(built, uri);

    for (bad, reason) in [
        (format!("http://{GUID_TEXT}"), "scheme"),
        ("res://not-a-guid".to_string(), "GUID"),
        (format!("res://{GUID_TEXT}?lang=zh&lang=en"), "duplicate"),
        (format!("res://{GUID_TEXT}?broken"), "key=value"),
        (format!("res://{GUID_TEXT}?"), "empty selector"),
        (format!("res://{GUID_TEXT}#"), "empty subresource"),
        (format!("res://{GUID_TEXT}#a#b"), "fragment"),
        (format!("res://{GUID_TEXT}?key=%ZZ"), "selector"),
    ] {
        let error = AssetUri::parse(&bad).unwrap_err();
        assert!(
            matches!(error, AssetError::InvalidAssetUri(_, ref message) if message.contains(reason)),
            "unexpected error for {bad:?}: {error:?}"
        );
    }
}

#[test]
fn asset_handle_table_tracks_generations_and_reuses_slots() {
    let mut table = AssetHandleTable::new();
    assert!(table.is_empty());
    let first = table.insert(AssetId(100));
    let second = table.insert(AssetId(200));
    assert_eq!(first.index, 0);
    assert_eq!(first.generation, 1);
    assert_eq!(second.index, 1);
    assert_eq!(table.len(), 2);
    assert_eq!(table.resolve(first), Some(AssetId(100)));
    assert_eq!(table.resolve(second), Some(AssetId(200)));
    assert!(table.contains(first));
    assert_eq!(table.resolve(AssetHandle::INVALID), None);
    assert_eq!(table.resolve(AssetHandle::new(0, 2)), None);
    assert_eq!(table.resolve(AssetHandle::new(9, 1)), None);

    assert_eq!(table.remove(first), Some(AssetId(100)));
    assert_eq!(table.remove(first), None);
    assert_eq!(table.resolve(first), None);
    assert_eq!(table.resolve(second), Some(AssetId(200)));
    assert_eq!(table.len(), 1);

    let reused = table.insert(AssetId(300));
    assert_eq!(reused.index, first.index);
    assert_eq!(reused.generation, 2);
    assert_eq!(table.resolve(reused), Some(AssetId(300)));
    assert_eq!(table.resolve(first), None);
    assert_eq!(table.len(), 2);

    assert_eq!(table.remove(reused), Some(AssetId(300)));
    assert_eq!(table.remove(second), Some(AssetId(200)));
    assert!(table.is_empty());
}

#[test]
fn rejects_malformed_hex_without_panicking() {
    let multibyte = "é".repeat(32);
    assert!(resonate_assets::ContentHash::from_hex(&multibyte).is_err());
    let invalid = "g".repeat(64);
    assert!(resonate_assets::ContentHash::from_hex(&invalid).is_err());
    let valid = "a".repeat(64);
    assert!(resonate_assets::ContentHash::from_hex(&valid).is_ok());
}
