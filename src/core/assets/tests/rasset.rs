use resonate_assets::{
    AssetError, RASSET_CONTAINER_FORMAT_VERSION, RASSET_FORMAT_ID_MAX_LEN, RASSET_HEADER_LEN,
    RASSET_MAGIC, decode_rasset, encode_rasset, validate_kind_id,
};

#[test]
fn rasset_header_layout_is_golden_and_payload_is_zero_copy() {
    let payload = b"shader payload bytes";
    let bytes = encode_rasset("resonate.shader", 1, payload).unwrap();

    assert_eq!(bytes.len(), RASSET_HEADER_LEN + payload.len());
    assert_eq!(&bytes[0..8], &RASSET_MAGIC);
    assert_eq!(&bytes[0..8], b"RASSET\0\0");
    assert_eq!(
        u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        RASSET_CONTAINER_FORMAT_VERSION
    );
    assert_eq!(
        u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        RASSET_HEADER_LEN as u32
    );
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(bytes[20..24].try_into().unwrap()), 1);
    assert_eq!(&bytes[24..39], b"resonate.shader");
    assert_eq!(bytes[39], 0);
    assert!(bytes[40..88].iter().all(|byte| *byte == 0));
    assert_eq!(
        u64::from_le_bytes(bytes[88..96].try_into().unwrap()),
        payload.len() as u64
    );
    assert_eq!(&bytes[96..128], blake3::hash(payload).as_bytes());
    assert_eq!(&bytes[128..], payload);

    let view = decode_rasset(&bytes).unwrap();
    assert_eq!(view.format_id, "resonate.shader");
    assert_eq!(view.format_version, 1);
    assert_eq!(view.flags, 0);
    assert_eq!(view.payload, payload);
    assert_eq!(view.payload.as_ptr(), bytes[128..].as_ptr());
    assert_eq!(view.payload_blake3, *blake3::hash(payload).as_bytes());
    let empty = encode_rasset("resonate.shader", 1, b"").unwrap();
    assert_eq!(empty.len(), RASSET_HEADER_LEN);
    assert!(decode_rasset(&empty).unwrap().payload.is_empty());
}

#[test]
fn asset_ids_follow_the_lowercase_dotted_grammar() {
    for valid in [
        "texture",
        "resonate.shader",
        "resonate.material",
        "resonate.document.toml",
        "com.example.game-custom_1",
        "a.b.c",
        &"a".repeat(RASSET_FORMAT_ID_MAX_LEN),
    ] {
        assert!(
            validate_kind_id(valid).is_ok(),
            "expected kind ID '{valid}' to be valid"
        );
    }
    let too_long = format!("a.{}", "b".repeat(RASSET_FORMAT_ID_MAX_LEN - 1));
    assert_eq!(too_long.len(), RASSET_FORMAT_ID_MAX_LEN + 1);
    for invalid in [
        "",
        ".",
        ".a",
        "a.",
        "a..b",
        "A.b",
        "1a.b",
        "a.1b",
        "a.b!",
        "a b",
        "a/b",
        "a\0b",
        "é",
        "-a",
        "_a",
        "a.-b",
        too_long.as_str(),
    ] {
        assert!(
            matches!(validate_kind_id(invalid), Err(AssetError::InvalidKindId(_))),
            "expected kind ID '{invalid}' to be rejected"
        );
    }
    assert!(matches!(
        encode_rasset("", 1, b"payload"),
        Err(AssetError::InvalidKindId(_))
    ));
    assert!(matches!(
        encode_rasset("resonate.shader", 0, b"payload"),
        Err(AssetError::InvalidRasset(_))
    ));
}

#[test]
fn rasset_shell_rejects_malformed_headers_lengths_and_hashes() {
    let payload = b"payload";
    let bytes = encode_rasset("test.kind", 3, payload).unwrap();

    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("magic")
    ));

    let mut bad = bytes.clone();
    bad[8..12].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("container format version")
    ));

    let mut bad = bytes.clone();
    bad[12..16].copy_from_slice(&64u32.to_le_bytes());
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("header size")
    ));

    let mut bad = bytes.clone();
    bad[16] = 1;
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("flags")
    ));

    let mut bad = bytes.clone();
    bad[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("payload format version")
    ));

    let mut bad = bytes.clone();
    bad[24..88].fill(b'a');
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("NUL")
    ));

    let mut bad = bytes.clone();
    bad[87] = 1;
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidKindId(_))
    ));

    let mut bad = bytes.clone();
    bad[24] = b'A';
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidKindId(_))
    ));

    let mut bad = bytes.clone();
    bad[88..96].copy_from_slice(&((payload.len() as u64) + 1).to_le_bytes());
    assert!(matches!(
        decode_rasset(&bad),
        Err(AssetError::InvalidRasset(message)) if message.contains("length")
    ));

    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(
        decode_rasset(&trailing),
        Err(AssetError::InvalidRasset(message)) if message.contains("length")
    ));
    assert!(matches!(
        decode_rasset(&bytes[..bytes.len() - 1]),
        Err(AssetError::InvalidRasset(message)) if message.contains("length")
    ));
    assert!(matches!(
        decode_rasset(&bytes[..RASSET_HEADER_LEN - 1]),
        Err(AssetError::InvalidRasset(message)) if message.contains("too short")
    ));
    assert!(matches!(
        decode_rasset(&[]),
        Err(AssetError::InvalidRasset(_))
    ));

    let mut bad_hash = bytes.clone();
    let last = bad_hash.len() - 1;
    bad_hash[last] ^= 0xFF;
    assert!(matches!(
        decode_rasset(&bad_hash),
        Err(AssetError::InvalidRasset(message)) if message.contains("checksum")
    ));
}
