//! Raw RGBA texture kind (`resonate.texture2d.raw`).
//!
//! Source `.texture.json` documents reference a sibling raw RGBA8 pixel file
//! and cook into a compact deterministic payload wrapped in the shared
//! `.rasset` container. PNG keeps using the self-describing `resonate.image.png`
//! format; both satisfy the semantic `resonate.texture2d` asset kind.

use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatDescriptor, AssetFormatRegistry, CookedPayloadDecoder, DecodedPayload,
    decode_rasset, encode_rasset,
};
use resonate_rhi::TextureFormat;
use serde::Deserialize;
use thiserror::Error;

use crate::binary::{Reader, Writer};

/// Semantic asset kind ID for 2D textures.
pub const COOKED_TEXTURE_KIND: &str = "resonate.texture2d";
/// Payload format ID for cooked raw RGBA8 textures.
pub const COOKED_TEXTURE_RAW_FORMAT: &str = "resonate.texture2d.raw";
/// Current cooked raw texture payload format version.
pub const COOKED_TEXTURE_RAW_FORMAT_VERSION: u32 = 1;
/// Magic prefix of the kind-owned raw texture payload.
pub const COOKED_TEXTURE_RAW_MAGIC: [u8; 8] = *b"RTEX\0\0\0\0";

const MAX_TEXTURE_DIMENSION: u32 = 16_384;
const MAX_PAYLOAD_BYTES: usize = 256 * 1024 * 1024;
const HEADER_BYTES: usize = COOKED_TEXTURE_RAW_MAGIC.len() + 12;
const CHANNELS: usize = 4;

/// Errors from raw texture source parsing and cooked payload decoding.
#[derive(Debug, Error)]
pub enum RawTextureError {
    #[error("I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("invalid texture source: {0}")]
    Source(String),
    #[error("invalid texture payload: {0}")]
    Payload(String),
    #[error("asset container error: {0}")]
    Asset(String),
}

/// Pixel layout of a raw RGBA texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RawTextureFormat {
    Rgba8Unorm,
    Rgba8UnormSrgb,
    /// Packed half-float RGBA used by renderer-generated lookup tables.
    Rgba16Float,
}

impl RawTextureFormat {
    pub const fn code(self) -> u32 {
        match self {
            Self::Rgba8Unorm => 1,
            Self::Rgba8UnormSrgb => 2,
            Self::Rgba16Float => 3,
        }
    }

    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Rgba8Unorm),
            2 => Some(Self::Rgba8UnormSrgb),
            3 => Some(Self::Rgba16Float),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rgba8Unorm => "rgba8unorm",
            Self::Rgba8UnormSrgb => "rgba8unorm-srgb",
            Self::Rgba16Float => "rgba16float",
        }
    }

    pub fn parse(value: &str) -> Result<Self, RawTextureError> {
        let normalized: String = value
            .chars()
            .filter(|character| !matches!(character, '-' | '_' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        match normalized.as_str() {
            "rgba8unorm" => Ok(Self::Rgba8Unorm),
            "rgba8unormsrgb" => Ok(Self::Rgba8UnormSrgb),
            "rgba16float" => Ok(Self::Rgba16Float),
            _ => Err(RawTextureError::Source(format!(
                "unsupported raw texture format '{value}'; expected rgba8unorm, rgba8unorm-srgb or rgba16float"
            ))),
        }
    }

    pub const fn rhi_format(self) -> TextureFormat {
        match self {
            Self::Rgba8Unorm => TextureFormat::Rgba8Unorm,
            Self::Rgba8UnormSrgb => TextureFormat::Rgba8UnormSrgb,
            Self::Rgba16Float => TextureFormat::Rgba16Float,
        }
    }

    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb => CHANNELS,
            Self::Rgba16Float => CHANNELS * 2,
        }
    }
}

/// Cooked or source raw RGBA8 texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTexture {
    pub width: u32,
    pub height: u32,
    pub format: RawTextureFormat,
    pub pixels: Vec<u8>,
}

impl RawTexture {
    pub fn new(
        width: u32,
        height: u32,
        format: RawTextureFormat,
        pixels: Vec<u8>,
    ) -> Result<Self, RawTextureError> {
        let texture = Self {
            width,
            height,
            format,
            pixels,
        };
        texture.validate()?;
        Ok(texture)
    }

    pub fn validate(&self) -> Result<(), RawTextureError> {
        if self.width == 0 || self.height == 0 {
            return Err(RawTextureError::Source(
                "texture dimensions must be greater than zero".to_string(),
            ));
        }
        if self.width > MAX_TEXTURE_DIMENSION || self.height > MAX_TEXTURE_DIMENSION {
            return Err(RawTextureError::Source(format!(
                "texture dimensions {}x{} exceed maximum {}",
                self.width, self.height, MAX_TEXTURE_DIMENSION
            )));
        }
        let expected = self.expected_pixel_bytes()?;
        if self.pixels.len() != expected {
            return Err(RawTextureError::Source(format!(
                "texture pixel data has {} bytes, expected {expected} for {}x{} {:?}",
                self.pixels.len(),
                self.width,
                self.height,
                self.format
            )));
        }
        Ok(())
    }

    fn expected_pixel_bytes(&self) -> Result<usize, RawTextureError> {
        let texels = usize::try_from(u64::from(self.width) * u64::from(self.height))
            .map_err(|_| RawTextureError::Payload("texture texel count overflow".to_string()))?;
        let bytes = texels
            .checked_mul(self.format.bytes_per_pixel())
            .ok_or_else(|| {
                RawTextureError::Payload("texture pixel byte size overflow".to_string())
            })?;
        if bytes > MAX_PAYLOAD_BYTES {
            return Err(RawTextureError::Payload(format!(
                "texture pixel data ({bytes} bytes) exceeds limit {MAX_PAYLOAD_BYTES}"
            )));
        }
        Ok(bytes)
    }

    /// Encode only the kind-owned payload without the `.rasset` shell.
    pub fn to_payload(&self) -> Result<Vec<u8>, RawTextureError> {
        self.validate()?;
        let mut writer = Writer::new();
        writer.bytes(&COOKED_TEXTURE_RAW_MAGIC);
        writer.u32(self.width);
        writer.u32(self.height);
        writer.u32(self.format.code());
        writer.bytes(&self.pixels);
        Ok(writer.finish())
    }

    /// Decode a `resonate.texture2d.raw` payload without an outer container.
    pub fn from_payload(payload: &[u8]) -> Result<Self, RawTextureError> {
        let mut reader = Reader::new(payload);
        let magic = reader
            .bytes(COOKED_TEXTURE_RAW_MAGIC.len())
            .map_err(payload_error)?;
        if magic != COOKED_TEXTURE_RAW_MAGIC {
            return Err(RawTextureError::Payload(
                "raw texture payload has bad magic".to_string(),
            ));
        }
        let width = reader.u32().map_err(payload_error)?;
        let height = reader.u32().map_err(payload_error)?;
        let format_code = reader.u32().map_err(payload_error)?;
        let format = RawTextureFormat::from_code(format_code).ok_or_else(|| {
            RawTextureError::Payload(format!(
                "raw texture payload has unknown pixel format code {format_code}"
            ))
        })?;
        if width == 0
            || height == 0
            || width > MAX_TEXTURE_DIMENSION
            || height > MAX_TEXTURE_DIMENSION
        {
            return Err(RawTextureError::Payload(format!(
                "raw texture dimensions {width}x{height} are invalid"
            )));
        }
        let expected_pixels = usize::try_from(u64::from(width) * u64::from(height))
            .ok()
            .and_then(|texels| texels.checked_mul(format.bytes_per_pixel()))
            .ok_or_else(|| {
                RawTextureError::Payload("texture pixel byte size overflow".to_string())
            })?;
        let expected_payload = HEADER_BYTES
            .checked_add(expected_pixels)
            .ok_or_else(|| RawTextureError::Payload("texture payload size overflow".to_string()))?;
        if expected_pixels > MAX_PAYLOAD_BYTES || expected_payload > MAX_PAYLOAD_BYTES {
            return Err(RawTextureError::Payload(format!(
                "texture payload exceeds limit {MAX_PAYLOAD_BYTES}"
            )));
        }
        if payload.len() != expected_payload {
            return Err(RawTextureError::Payload(format!(
                "payload length {} does not match declared texture size {expected_payload}",
                payload.len()
            )));
        }
        let pixels = reader
            .bytes(expected_pixels)
            .map_err(payload_error)?
            .to_vec();
        reader.finish().map_err(RawTextureError::Payload)?;
        Self::new(width, height, format, pixels).map_err(|error| match error {
            RawTextureError::Source(message) => RawTextureError::Payload(message),
            other => other,
        })
    }

    /// Encode the texture into the shared `.rasset` container.
    pub fn to_bytes(&self) -> Result<Vec<u8>, RawTextureError> {
        let payload = self.to_payload()?;
        encode_rasset(
            COOKED_TEXTURE_RAW_FORMAT,
            COOKED_TEXTURE_RAW_FORMAT_VERSION,
            &payload,
        )
        .map_err(|error| RawTextureError::Asset(error.to_string()))
    }

    /// Decode a `.rasset` file carrying the `resonate.texture2d.raw` format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RawTextureError> {
        let view =
            decode_rasset(bytes).map_err(|error| RawTextureError::Asset(error.to_string()))?;
        if view.format_id != COOKED_TEXTURE_RAW_FORMAT {
            return Err(RawTextureError::Asset(format!(
                "expected asset format '{COOKED_TEXTURE_RAW_FORMAT}', found '{}'",
                view.format_id
            )));
        }
        if view.format_version != COOKED_TEXTURE_RAW_FORMAT_VERSION {
            return Err(RawTextureError::Asset(format!(
                "unsupported raw texture format version {} (expected {COOKED_TEXTURE_RAW_FORMAT_VERSION})",
                view.format_version
            )));
        }
        Self::from_payload(view.payload)
    }

    pub fn content_hash(&self) -> Result<String, RawTextureError> {
        Ok(blake3::hash(&self.to_bytes()?).to_hex().to_string())
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), RawTextureError> {
        let bytes = self.to_bytes()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| RawTextureError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        fs::write(path, bytes).map_err(|error| RawTextureError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }

    pub fn read_from_path(path: &Path) -> Result<Self, RawTextureError> {
        let bytes = fs::read(path).map_err(|error| RawTextureError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::from_bytes(&bytes)
    }
}

/// Payload decoder for the `resonate.texture2d.raw` format.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawTexturePayloadDecoder;

impl CookedPayloadDecoder for RawTexturePayloadDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        RawTexture::from_payload(payload)
            .map(|texture| Box::new(texture) as DecodedPayload)
            .map_err(|error| AssetError::InvalidCookedPayload {
                format_id: COOKED_TEXTURE_RAW_FORMAT.to_string(),
                message: error.to_string(),
            })
    }
}

/// Payload format descriptor for `resonate.texture2d.raw`.
pub fn raw_texture_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        COOKED_TEXTURE_RAW_FORMAT,
        COOKED_TEXTURE_RAW_FORMAT_VERSION,
        Arc::new(RawTexturePayloadDecoder),
    )
    .with_extension("rasset")
    .with_canonical_extension("rasset")
}

/// Register the `resonate.texture2d.raw` payload format.
pub fn register_raw_texture_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(raw_texture_format_descriptor())
}

#[derive(Debug, Deserialize)]
struct TextureSourceDocument {
    width: u32,
    height: u32,
    format: String,
    pixels: String,
}

/// Build a raw texture from `.texture.json` metadata and already-loaded pixel
/// bytes. The `pixels` field names the source pixel file for standalone cooks
/// and is not used to resolve pixel bytes here.
pub fn parse_raw_texture_source_parts(
    metadata_json: &str,
    pixel_bytes: &[u8],
) -> Result<RawTexture, RawTextureError> {
    let document: TextureSourceDocument = serde_json::from_str(metadata_json).map_err(|error| {
        RawTextureError::Source(format!("invalid texture source JSON: {error}"))
    })?;
    let format = RawTextureFormat::parse(&document.format)?;
    RawTexture::new(
        document.width,
        document.height,
        format,
        pixel_bytes.to_vec(),
    )
}

/// Read a `.texture.json` source and its sibling raw RGBA pixel file.
pub fn read_raw_texture_source(path: &Path) -> Result<RawTexture, RawTextureError> {
    let metadata_json = fs::read_to_string(path).map_err(|error| RawTextureError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    let document: TextureSourceDocument =
        serde_json::from_str(&metadata_json).map_err(|error| {
            RawTextureError::Source(format!("invalid texture source JSON: {error}"))
        })?;
    let pixel_relative = Path::new(&document.pixels);
    if document.pixels.trim().is_empty()
        || document.pixels.contains('\0')
        || pixel_relative.is_absolute()
        || pixel_relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(RawTextureError::Source(format!(
            "texture source pixel path '{}' must be a plain relative file name",
            document.pixels
        )));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let pixel_path = parent.join(pixel_relative);
    let pixel_bytes = fs::read(&pixel_path).map_err(|error| RawTextureError::Io {
        path: pixel_path.display().to_string(),
        message: error.to_string(),
    })?;
    parse_raw_texture_source_parts(&metadata_json, &pixel_bytes)
}

fn payload_error(message: String) -> RawTextureError {
    RawTextureError::Payload(message)
}
