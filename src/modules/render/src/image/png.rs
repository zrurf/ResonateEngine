use std::fs;
use std::path::Path;
use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetKindDescriptor, AssetKindRegistry,
    CookedPayloadDecoder, DecodedPayload, PayloadContainer,
};
use thiserror::Error;

/// Semantic kind ID for 2D textures (self-describing PNG and raw formats).
pub const COOKED_PNG_KIND: &str = crate::texture::COOKED_TEXTURE_KIND;
/// Payload format ID for PNG image assets (self-describing container).
pub const COOKED_PNG_FORMAT: &str = "resonate.image.png";
/// Current PNG image format version.
pub const COOKED_PNG_FORMAT_VERSION: u32 = 1;
/// PNG file signature.
pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

const MAX_PNG_BYTES: usize = 512 * 1024 * 1024;
const MAX_CHUNKS: usize = 1_000_000;

/// Errors from PNG container validation.
#[derive(Debug, Error)]
pub enum PngError {
    #[error("I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("invalid PNG container: {0}")]
    Invalid(String),
}

/// PNG color type from the IHDR chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngColorType {
    Grayscale,
    Rgb,
    Indexed,
    GrayscaleAlpha,
    Rgba,
}

impl PngColorType {
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Grayscale,
            2 => Self::Rgb,
            3 => Self::Indexed,
            4 => Self::GrayscaleAlpha,
            6 => Self::Rgba,
            _ => return None,
        })
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Grayscale => 0,
            Self::Rgb => 2,
            Self::Indexed => 3,
            Self::GrayscaleAlpha => 4,
            Self::Rgba => 6,
        }
    }
}

/// Validated PNG container metadata plus canonical PNG bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngImage {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub color_type: PngColorType,
    pub interlaced: bool,
    pub bytes: Vec<u8>,
}

impl PngImage {
    /// Validate PNG structure and return metadata with the original bytes.
    ///
    /// Full pixel decompression is intentionally deferred to the texture
    /// upload path; this validates the self-describing container itself:
    /// signature, chunk lengths, CRCs, IHDR fields, IDAT presence and IEND.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PngError> {
        if bytes.len() > MAX_PNG_BYTES {
            return Err(PngError::Invalid(format!(
                "file size {} exceeds limit {MAX_PNG_BYTES}",
                bytes.len()
            )));
        }
        if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
            return Err(PngError::Invalid(
                "missing or truncated PNG signature".to_string(),
            ));
        }
        let mut offset = 8usize;
        let mut chunk_count = 0usize;
        let mut ihdr: Option<(u32, u32, u8, PngColorType, bool)> = None;
        let mut saw_idat = false;
        let mut saw_plte = false;
        let mut saw_iend = false;
        while offset < bytes.len() {
            chunk_count += 1;
            if chunk_count > MAX_CHUNKS {
                return Err(PngError::Invalid(format!(
                    "chunk count exceeds limit {MAX_CHUNKS}"
                )));
            }
            if bytes.len() - offset < 12 {
                return Err(PngError::Invalid(format!(
                    "truncated chunk header at offset {offset}"
                )));
            }
            let length =
                u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("4-byte length"))
                    as usize;
            let chunk_type = &bytes[offset + 4..offset + 8];
            if !chunk_type.iter().all(|byte| byte.is_ascii_alphabetic()) {
                return Err(PngError::Invalid(format!(
                    "invalid chunk type at offset {}",
                    offset + 4
                )));
            }
            let data_start = offset + 8;
            let data_end = data_start
                .checked_add(length)
                .ok_or_else(|| PngError::Invalid("chunk length overflow".to_string()))?;
            let crc_end = data_end
                .checked_add(4)
                .ok_or_else(|| PngError::Invalid("chunk CRC offset overflow".to_string()))?;
            if crc_end > bytes.len() {
                return Err(PngError::Invalid(format!(
                    "chunk '{}' extends past end of file",
                    String::from_utf8_lossy(chunk_type)
                )));
            }
            let stored_crc =
                u32::from_be_bytes(bytes[data_end..crc_end].try_into().expect("4-byte CRC"));
            let actual_crc = crc32(&bytes[offset + 4..data_end]);
            if stored_crc != actual_crc {
                return Err(PngError::Invalid(format!(
                    "chunk '{}' CRC mismatch: stored 0x{stored_crc:08x}, computed 0x{actual_crc:08x}",
                    String::from_utf8_lossy(chunk_type)
                )));
            }
            let data = &bytes[data_start..data_end];
            if ihdr.is_none() && chunk_type != b"IHDR" {
                return Err(PngError::Invalid("first chunk must be IHDR".to_string()));
            }
            match chunk_type {
                b"IHDR" => {
                    if ihdr.is_some() {
                        return Err(PngError::Invalid("duplicate IHDR chunk".to_string()));
                    }
                    if length != 13 {
                        return Err(PngError::Invalid(format!(
                            "IHDR length must be 13, found {length}"
                        )));
                    }
                    let width = u32::from_be_bytes(data[0..4].try_into().expect("4-byte width"));
                    let height = u32::from_be_bytes(data[4..8].try_into().expect("4-byte height"));
                    if width == 0 || height == 0 {
                        return Err(PngError::Invalid(
                            "PNG width and height must be greater than zero".to_string(),
                        ));
                    }
                    if width > i32::MAX as u32 || height > i32::MAX as u32 {
                        return Err(PngError::Invalid(
                            "PNG dimensions exceed supported range".to_string(),
                        ));
                    }
                    let bit_depth = data[8];
                    let color_type = PngColorType::from_code(data[9]).ok_or_else(|| {
                        PngError::Invalid(format!("unsupported PNG color type {}", data[9]))
                    })?;
                    validate_color_depth(color_type, bit_depth)?;
                    if data[10] != 0 {
                        return Err(PngError::Invalid(format!(
                            "unsupported PNG compression method {}",
                            data[10]
                        )));
                    }
                    if data[11] != 0 {
                        return Err(PngError::Invalid(format!(
                            "unsupported PNG filter method {}",
                            data[11]
                        )));
                    }
                    let interlaced = match data[12] {
                        0 => false,
                        1 => true,
                        other => {
                            return Err(PngError::Invalid(format!(
                                "unsupported PNG interlace method {other}"
                            )));
                        }
                    };
                    ihdr = Some((width, height, bit_depth, color_type, interlaced));
                }
                b"PLTE" => {
                    if length == 0 || !length.is_multiple_of(3) || length > 256 * 3 {
                        return Err(PngError::Invalid(format!("invalid PLTE length {length}")));
                    }
                    saw_plte = true;
                }
                b"IDAT" => {
                    if ihdr.as_ref().is_some_and(|(_, _, _, color_type, _)| {
                        *color_type == PngColorType::Indexed
                    }) && !saw_plte
                    {
                        return Err(PngError::Invalid(
                            "indexed PNG requires PLTE before IDAT".to_string(),
                        ));
                    }
                    saw_idat = true;
                }
                b"IEND" => {
                    if length != 0 {
                        return Err(PngError::Invalid(format!(
                            "IEND length must be 0, found {length}"
                        )));
                    }
                    saw_iend = true;
                    offset = crc_end;
                    break;
                }
                _ => {}
            }
            offset = crc_end;
        }
        if !saw_iend {
            return Err(PngError::Invalid("missing IEND chunk".to_string()));
        }
        if offset != bytes.len() {
            return Err(PngError::Invalid(format!(
                "{} trailing bytes after IEND",
                bytes.len() - offset
            )));
        }
        if !saw_idat {
            return Err(PngError::Invalid("missing IDAT chunk".to_string()));
        }
        let (width, height, bit_depth, color_type, interlaced) =
            ihdr.ok_or_else(|| PngError::Invalid("missing IHDR chunk".to_string()))?;
        Ok(Self {
            width,
            height,
            bit_depth,
            color_type,
            interlaced,
            bytes: bytes.to_vec(),
        })
    }

    pub fn read_from_path(path: &Path) -> Result<Self, PngError> {
        let bytes = fs::read(path).map_err(|error| PngError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::from_bytes(&bytes)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, PngError> {
        Self::from_bytes(&self.bytes)?;
        Ok(self.bytes.clone())
    }

    pub fn content_hash(&self) -> String {
        blake3::hash(&self.bytes).to_hex().to_string()
    }
}

fn validate_color_depth(color_type: PngColorType, bit_depth: u8) -> Result<(), PngError> {
    let valid = match color_type {
        PngColorType::Grayscale => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        PngColorType::Rgb => matches!(bit_depth, 8 | 16),
        PngColorType::Indexed => matches!(bit_depth, 1 | 2 | 4 | 8),
        PngColorType::GrayscaleAlpha | PngColorType::Rgba => matches!(bit_depth, 8 | 16),
    };
    if !valid {
        return Err(PngError::Invalid(format!(
            "bit depth {bit_depth} is invalid for PNG color type {:?}",
            color_type
        )));
    }
    Ok(())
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

/// Payload decoder for the `resonate.image.png` self-describing format.
#[derive(Debug, Clone, Copy, Default)]
pub struct PngPayloadDecoder;

impl CookedPayloadDecoder for PngPayloadDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        PngImage::from_bytes(payload)
            .map(|image| Box::new(image) as DecodedPayload)
            .map_err(|error| AssetError::InvalidCookedPayload {
                format_id: COOKED_PNG_FORMAT.to_string(),
                message: error.to_string(),
            })
    }
}

/// Semantic kind descriptor for `resonate.texture2d`.
pub fn png_kind_descriptor() -> AssetKindDescriptor {
    AssetKindDescriptor::new(COOKED_PNG_KIND, COOKED_PNG_FORMAT_VERSION)
        .with_format(COOKED_PNG_FORMAT)
        .with_format(crate::texture::COOKED_TEXTURE_RAW_FORMAT)
}

/// Register the `resonate.texture2d` semantic kind.
pub fn register_png_kind(registry: &mut AssetKindRegistry) -> Result<(), AssetError> {
    registry.register_builtin(png_kind_descriptor())
}

/// Payload format descriptor for `resonate.image.png`.
pub fn png_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        COOKED_PNG_FORMAT,
        COOKED_PNG_FORMAT_VERSION,
        Arc::new(PngPayloadDecoder),
    )
    .with_container(PayloadContainer::SelfDescribing)
    .with_extension("png")
    .with_canonical_extension("png")
    .with_mime_type("image/png")
    .with_magic(PNG_SIGNATURE)
    .with_streaming(true)
    .with_random_access(true)
}

/// Register the `resonate.image.png` payload format.
pub fn register_png_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(png_format_descriptor())
}
