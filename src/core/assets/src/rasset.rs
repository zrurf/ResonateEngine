//! Shared `.rasset` cooked asset container and asset identifier validation.
//!
//! The shell decoder validates only the fixed 128-byte header, exact length,
//! payload hash, and payload format ID syntax. Payload bytes are owned by
//! format codecs.

use std::any::Any;
use std::fmt;

use crate::AssetError;

/// Magic bytes at the start of every `.rasset` file.
pub const RASSET_MAGIC: [u8; 8] = *b"RASSET\0\0";
/// Fixed size of the `.rasset` header; payload starts immediately after it.
pub const RASSET_HEADER_LEN: usize = 128;
/// Current `.rasset` outer container format version.
pub const RASSET_CONTAINER_FORMAT_VERSION: u32 = 1;
/// Maximum payload format ID length, excluding the terminating NUL byte.
pub const RASSET_FORMAT_ID_MAX_LEN: usize = 63;

const FLAGS_OFFSET: usize = 16;
const FORMAT_VERSION_OFFSET: usize = 20;
const FORMAT_ID_OFFSET: usize = 24;
const FORMAT_ID_FIELD_LEN: usize = 64;
const PAYLOAD_SIZE_OFFSET: usize = 88;
const PAYLOAD_BLAKE3_OFFSET: usize = 96;
const PAYLOAD_OFFSET: usize = RASSET_HEADER_LEN;

/// Borrowed view of a validated `.rasset` shell and its opaque payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RassetView<'a> {
    /// Validated ASCII payload format ID.
    pub format_id: &'a str,
    /// Payload format version owned by the format codec.
    pub format_version: u32,
    /// Reserved shell flags; currently always zero.
    pub flags: u32,
    /// Opaque payload starting at byte offset 128.
    pub payload: &'a [u8],
    /// BLAKE3-256 of the payload as stored in the shell header.
    pub payload_blake3: [u8; 32],
}

/// How the logical asset bytes are framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PayloadContainer {
    /// Raw binary payload wrapped in the shared 128-byte `.rasset` shell.
    #[default]
    Rasset,
    /// Already a self-describing standard container (PNG, MP4, ...); no shell.
    SelfDescribing,
    /// Arbitrary opaque bytes stored as-is (no engine payload decoder).
    Opaque,
}

impl fmt::Display for PayloadContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rasset => ".rasset",
            Self::SelfDescribing => "self-describing",
            Self::Opaque => "opaque",
        })
    }
}

/// Opaque raw asset bytes decoded through the `opaque` container policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFile {
    bytes: Vec<u8>,
}

impl RawFile {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Owned decoded payload together with asset/format metadata used for routing.
pub struct DecodedAsset {
    pub kind_id: String,
    pub format_id: String,
    pub format_version: u32,
    pub container: PayloadContainer,
    pub payload_size: usize,
    pub content_blake3: [u8; 32],
    pub value: Box<dyn Any + Send + Sync>,
}

impl DecodedAsset {
    /// Borrow the decoded value when it has the requested concrete type.
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.value.downcast_ref::<T>()
    }

    /// Consume the decoded value when it has the requested concrete type.
    pub fn into_value<T: 'static>(self) -> Result<T, AssetError> {
        self.value.downcast::<T>().map(|value| *value).map_err(|_| {
            AssetError::UnexpectedDecodedType {
                expected: std::any::type_name::<T>().to_string(),
            }
        })
    }

    /// Borrow the decoded bytes when this asset uses the opaque container.
    pub fn raw_file(&self) -> Option<&RawFile> {
        self.downcast_ref::<RawFile>()
    }
}

impl fmt::Debug for DecodedAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedAsset")
            .field("kind_id", &self.kind_id)
            .field("format_id", &self.format_id)
            .field("format_version", &self.format_version)
            .field("container", &self.container)
            .field("payload_size", &self.payload_size)
            .field("content_blake3", &self.content_blake3)
            .finish_non_exhaustive()
    }
}

/// Validate an asset kind or format ID against the lowercase dotted grammar.
pub fn validate_kind_id(kind_id: &str) -> Result<(), AssetError> {
    if kind_id.is_empty() {
        return Err(AssetError::InvalidKindId(
            "asset identifier must not be empty".to_string(),
        ));
    }
    if kind_id.len() > RASSET_FORMAT_ID_MAX_LEN {
        return Err(AssetError::InvalidKindId(format!(
            "asset identifier '{kind_id}' is {} bytes; maximum is {RASSET_FORMAT_ID_MAX_LEN}",
            kind_id.len()
        )));
    }
    for segment in kind_id.split('.') {
        let mut bytes = segment.bytes();
        let Some(first) = bytes.next() else {
            return Err(AssetError::InvalidKindId(format!(
                "asset identifier '{kind_id}' contains an empty segment"
            )));
        };
        if !first.is_ascii_lowercase() {
            return Err(AssetError::InvalidKindId(format!(
                "asset identifier '{kind_id}' segment must start with a lowercase ASCII letter"
            )));
        }
        if !bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        }) {
            return Err(AssetError::InvalidKindId(format!(
                "asset identifier '{kind_id}' contains a character outside [a-z0-9_-]"
            )));
        }
    }
    Ok(())
}

/// Returns true when an identifier is reserved for engine built-ins.
pub fn is_reserved_builtin_id(id: &str) -> bool {
    id == "resonate" || id.starts_with("resonate.")
}

/// Wrap a payload format in the shared `.rasset` shell.
pub fn encode_rasset(
    format_id: &str,
    format_version: u32,
    payload: &[u8],
) -> Result<Vec<u8>, AssetError> {
    validate_kind_id(format_id)?;
    if format_version == 0 {
        return Err(AssetError::InvalidRasset(format!(
            "format '{format_id}' version must be greater than zero"
        )));
    }
    let payload_size = u64::try_from(payload.len())
        .map_err(|_| AssetError::InvalidRasset("payload length exceeds u64".to_string()))?;
    let mut bytes = Vec::with_capacity(PAYLOAD_OFFSET + payload.len());
    bytes.extend_from_slice(&RASSET_MAGIC);
    bytes.extend_from_slice(&RASSET_CONTAINER_FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(RASSET_HEADER_LEN as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&format_version.to_le_bytes());
    let mut format_field = [0u8; FORMAT_ID_FIELD_LEN];
    format_field[..format_id.len()].copy_from_slice(format_id.as_bytes());
    bytes.extend_from_slice(&format_field);
    bytes.extend_from_slice(&payload_size.to_le_bytes());
    bytes.extend_from_slice(blake3::hash(payload).as_bytes());
    debug_assert_eq!(bytes.len(), PAYLOAD_OFFSET);
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

/// Decode and validate the `.rasset` shell without interpreting the payload.
pub fn decode_rasset(bytes: &[u8]) -> Result<RassetView<'_>, AssetError> {
    if bytes.len() < RASSET_HEADER_LEN {
        return Err(AssetError::InvalidRasset(format!(
            "asset container is too short: {} bytes (minimum {RASSET_HEADER_LEN})",
            bytes.len()
        )));
    }
    if bytes[..8] != RASSET_MAGIC {
        return Err(AssetError::InvalidRasset(
            "asset container magic is not RASSET\\0\\0".to_string(),
        ));
    }
    let container_version = read_u32(bytes, 8);
    if container_version != RASSET_CONTAINER_FORMAT_VERSION {
        return Err(AssetError::InvalidRasset(format!(
            "unsupported asset container format version {container_version} (expected {RASSET_CONTAINER_FORMAT_VERSION})"
        )));
    }
    let header_size = read_u32(bytes, 12);
    if header_size as usize != RASSET_HEADER_LEN {
        return Err(AssetError::InvalidRasset(format!(
            "asset container header size {header_size} does not match expected {RASSET_HEADER_LEN}"
        )));
    }
    let flags = read_u32(bytes, FLAGS_OFFSET);
    if flags != 0 {
        return Err(AssetError::InvalidRasset(format!(
            "unsupported asset container flags 0x{flags:08x}"
        )));
    }
    let format_version = read_u32(bytes, FORMAT_VERSION_OFFSET);
    if format_version == 0 {
        return Err(AssetError::InvalidRasset(
            "payload format version must be greater than zero".to_string(),
        ));
    }

    let format_field = &bytes[FORMAT_ID_OFFSET..FORMAT_ID_OFFSET + FORMAT_ID_FIELD_LEN];
    let format_end = format_field
        .iter()
        .position(|&byte| byte == 0)
        .ok_or_else(|| {
            AssetError::InvalidRasset(
                "payload format ID field is not NUL-terminated within 64 bytes".to_string(),
            )
        })?;
    if format_end == 0 || format_end > RASSET_FORMAT_ID_MAX_LEN {
        return Err(AssetError::InvalidKindId(
            "payload format ID effective length must be in 1..=63 bytes".to_string(),
        ));
    }
    if format_field[format_end..].iter().any(|&byte| byte != 0) {
        return Err(AssetError::InvalidKindId(
            "payload format ID field has non-zero bytes after the terminating NUL".to_string(),
        ));
    }
    let format_id = std::str::from_utf8(&format_field[..format_end]).map_err(|_| {
        AssetError::InvalidKindId(
            "payload format ID must contain only ASCII characters".to_string(),
        )
    })?;
    validate_kind_id(format_id)?;

    let payload_size = read_u64(bytes, PAYLOAD_SIZE_OFFSET);
    let payload_size = usize::try_from(payload_size).map_err(|_| {
        AssetError::InvalidRasset("payload size exceeds host address space".to_string())
    })?;
    let expected_len = RASSET_HEADER_LEN.checked_add(payload_size).ok_or_else(|| {
        AssetError::InvalidRasset("payload size overflows container length".to_string())
    })?;
    if bytes.len() != expected_len {
        return Err(AssetError::InvalidRasset(format!(
            "asset container length {} does not match expected {expected_len}",
            bytes.len()
        )));
    }
    let payload = &bytes[PAYLOAD_OFFSET..];
    let stored_hash = &bytes[PAYLOAD_BLAKE3_OFFSET..PAYLOAD_BLAKE3_OFFSET + 32];
    if blake3::hash(payload).as_bytes() != stored_hash {
        return Err(AssetError::InvalidRasset(
            "asset container payload checksum mismatch".to_string(),
        ));
    }
    let mut payload_blake3 = [0u8; 32];
    payload_blake3.copy_from_slice(stored_hash);
    Ok(RassetView {
        format_id,
        format_version,
        flags,
        payload,
        payload_blake3,
    })
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("header field has four bytes"),
    )
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("header field has eight bytes"),
    )
}
