//! Cooked asset payload format registry and codec descriptors.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::{
    AssetCatalog, AssetError, AssetRecord, ContentHash, DecodedAsset, PayloadContainer, RassetView,
    RawFile, decode_rasset, is_reserved_builtin_id, validate_kind_id,
};

/// Type-erased decoded value produced by a format payload decoder.
pub type DecodedPayload = Box<dyn Any + Send + Sync>;

/// Decoder for one cooked payload format's opaque payload bytes.
pub trait CookedPayloadDecoder: Send + Sync + fmt::Debug {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError>;
}

/// Owned decoded payload plus format/container metadata.
pub struct DecodedFormatPayload {
    pub format_id: String,
    pub format_version: u32,
    pub container: PayloadContainer,
    pub payload_size: usize,
    pub content_blake3: [u8; 32],
    pub value: DecodedPayload,
}

impl DecodedFormatPayload {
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
}

impl fmt::Debug for DecodedFormatPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedFormatPayload")
            .field("format_id", &self.format_id)
            .field("format_version", &self.format_version)
            .field("container", &self.container)
            .field("payload_size", &self.payload_size)
            .field("content_blake3", &self.content_blake3)
            .finish_non_exhaustive()
    }
}

/// Declarative description and codec for one payload/container format.
#[derive(Debug, Clone)]
pub struct AssetFormatDescriptor {
    pub id: String,
    pub format_version: u32,
    pub supports_streaming: bool,
    pub supports_random_access: bool,
    pub canonical_extension: Option<String>,
    extensions: Vec<String>,
    mime_types: Vec<String>,
    magic_prefixes: Vec<Vec<u8>>,
    container: PayloadContainer,
    decoder: Arc<dyn CookedPayloadDecoder>,
}

impl AssetFormatDescriptor {
    pub fn new(
        id: impl Into<String>,
        format_version: u32,
        decoder: Arc<dyn CookedPayloadDecoder>,
    ) -> Self {
        Self {
            id: id.into(),
            format_version,
            supports_streaming: false,
            supports_random_access: false,
            canonical_extension: None,
            extensions: Vec::new(),
            mime_types: Vec::new(),
            magic_prefixes: Vec::new(),
            container: PayloadContainer::Rasset,
            decoder,
        }
    }

    pub fn with_streaming(mut self, supports: bool) -> Self {
        self.supports_streaming = supports;
        self
    }

    pub fn with_random_access(mut self, supports: bool) -> Self {
        self.supports_random_access = supports;
        self
    }

    pub fn with_container(mut self, container: PayloadContainer) -> Self {
        self.container = container;
        self
    }

    pub fn with_canonical_extension(mut self, extension: impl Into<String>) -> Self {
        self.canonical_extension = Some(
            extension
                .into()
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase(),
        );
        self
    }

    pub fn with_extension(mut self, extension: impl Into<String>) -> Self {
        let extension = extension
            .into()
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if !extension.is_empty() && !self.extensions.contains(&extension) {
            self.extensions.push(extension);
        }
        self
    }

    pub fn with_mime_type(mut self, mime_type: impl Into<String>) -> Self {
        let mime_type = mime_type.into().trim().to_ascii_lowercase();
        if !mime_type.is_empty() && !self.mime_types.contains(&mime_type) {
            self.mime_types.push(mime_type);
        }
        self
    }

    pub fn with_magic(mut self, prefix: impl Into<Vec<u8>>) -> Self {
        let prefix = prefix.into();
        if !prefix.is_empty() {
            self.magic_prefixes.push(prefix);
        }
        self
    }

    pub fn container(&self) -> PayloadContainer {
        self.container
    }

    pub fn decoder(&self) -> &Arc<dyn CookedPayloadDecoder> {
        &self.decoder
    }

    pub fn extensions(&self) -> &[String] {
        &self.extensions
    }

    pub fn mime_types(&self) -> &[String] {
        &self.mime_types
    }

    pub fn magic_prefixes(&self) -> &[Vec<u8>] {
        &self.magic_prefixes
    }

    pub fn matches_magic(&self, bytes: &[u8]) -> bool {
        self.magic_prefixes
            .iter()
            .any(|prefix| bytes.starts_with(prefix))
    }

    pub fn supports_extension(&self, extension: &str) -> bool {
        let normalized = extension
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        !normalized.is_empty() && self.extensions.iter().any(|item| item == &normalized)
    }
}

/// Registry of cooked payload/container formats and codecs.
#[derive(Debug, Clone, Default)]
pub struct AssetFormatRegistry {
    formats: BTreeMap<String, AssetFormatDescriptor>,
}

impl AssetFormatRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, descriptor: AssetFormatDescriptor) -> Result<(), AssetError> {
        if is_reserved_builtin_id(&descriptor.id) {
            return Err(AssetError::ReservedNamespace(descriptor.id));
        }
        self.register_inner(descriptor)
    }

    /// Register an engine built-in format under the reserved `resonate.` namespace.
    pub fn register_builtin(
        &mut self,
        descriptor: AssetFormatDescriptor,
    ) -> Result<(), AssetError> {
        self.register_inner(descriptor)
    }

    fn register_inner(&mut self, descriptor: AssetFormatDescriptor) -> Result<(), AssetError> {
        validate_kind_id(&descriptor.id)?;
        if descriptor.format_version == 0 {
            return Err(AssetError::InvalidAssetFormat(format!(
                "asset format '{}' version must be greater than zero",
                descriptor.id
            )));
        }
        if let Some(extension) = &descriptor.canonical_extension
            && (extension.is_empty()
                || !extension
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
        {
            return Err(AssetError::InvalidAssetFormat(format!(
                "asset format '{}' has invalid canonical extension '{extension}'",
                descriptor.id
            )));
        }
        if self.formats.contains_key(&descriptor.id) {
            return Err(AssetError::InvalidAssetFormat(format!(
                "duplicate asset format '{}'",
                descriptor.id
            )));
        }
        self.formats.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    pub fn unregister(&mut self, id: &str) -> Option<AssetFormatDescriptor> {
        self.formats.remove(id)
    }

    pub fn get(&self, id: &str) -> Option<&AssetFormatDescriptor> {
        self.formats.get(id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.formats.contains_key(id)
    }

    pub fn formats(&self) -> impl Iterator<Item = &AssetFormatDescriptor> {
        self.formats.values()
    }

    pub fn len(&self) -> usize {
        self.formats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    pub fn validate_record(&self, record: &AssetRecord) -> Result<(), AssetError> {
        let descriptor = self
            .formats
            .get(&record.format)
            .ok_or_else(|| AssetError::UnknownFormat(record.format.clone()))?;
        if record.format_version != descriptor.format_version {
            return Err(AssetError::UnsupportedFormatVersion {
                format: record.format.clone(),
                expected: descriptor.format_version,
                actual: record.format_version,
            });
        }
        Ok(())
    }

    pub fn validate_catalog(&self, catalog: &AssetCatalog) -> Result<(), AssetError> {
        for record in catalog.iter() {
            self.validate_record(record)?;
        }
        Ok(())
    }

    /// Detect a format from content magic first, then extension hint.
    pub fn detect(
        &self,
        bytes: &[u8],
        extension_hint: Option<&str>,
    ) -> Option<&AssetFormatDescriptor> {
        let mut best_magic: Option<(&AssetFormatDescriptor, usize)> = None;
        for descriptor in self.formats.values() {
            let longest = descriptor
                .magic_prefixes
                .iter()
                .filter(|prefix| bytes.starts_with(prefix))
                .map(Vec::len)
                .max();
            if let Some(length) = longest {
                let replace = match best_magic {
                    None => true,
                    Some((current, current_len)) => {
                        length > current_len
                            || (length == current_len && descriptor.id < current.id)
                    }
                };
                if replace {
                    best_magic = Some((descriptor, length));
                }
            }
        }
        if let Some((descriptor, _)) = best_magic {
            return Some(descriptor);
        }
        let extension = extension_hint?;
        self.formats
            .values()
            .find(|descriptor| descriptor.supports_extension(extension))
    }

    /// Decode raw payload bytes for a specific format and container policy.
    pub fn decode_payload(
        &self,
        format_id: &str,
        format_version: u32,
        payload: &[u8],
        container: PayloadContainer,
    ) -> Result<DecodedFormatPayload, AssetError> {
        let descriptor = self
            .formats
            .get(format_id)
            .ok_or_else(|| AssetError::UnknownFormat(format_id.to_string()))?;
        if format_version != descriptor.format_version {
            return Err(AssetError::UnsupportedFormatVersion {
                format: format_id.to_string(),
                expected: descriptor.format_version,
                actual: format_version,
            });
        }
        if descriptor.container != container {
            return Err(AssetError::ContainerMismatch {
                format_id: format_id.to_string(),
                expected: descriptor.container,
                actual: container,
            });
        }
        let value = if container == PayloadContainer::Opaque {
            Box::new(RawFile::new(payload.to_vec())) as DecodedPayload
        } else {
            descriptor
                .decoder
                .decode(payload)
                .map_err(|error| match error {
                    AssetError::InvalidCookedPayload { .. } => error,
                    other => AssetError::InvalidCookedPayload {
                        format_id: format_id.to_string(),
                        message: other.to_string(),
                    },
                })?
        };
        Ok(DecodedFormatPayload {
            format_id: format_id.to_string(),
            format_version,
            container,
            payload_size: payload.len(),
            content_blake3: *ContentHash::hash(payload).as_bytes(),
            value,
        })
    }

    /// Route a validated `.rasset` shell view to its format decoder.
    pub fn decode_view(&self, view: &RassetView<'_>) -> Result<DecodedFormatPayload, AssetError> {
        let mut decoded = self.decode_payload(
            view.format_id,
            view.format_version,
            view.payload,
            PayloadContainer::Rasset,
        )?;
        decoded.content_blake3 = view.payload_blake3;
        Ok(decoded)
    }

    /// Decode a full `.rasset` byte stream through shell validation and format routing.
    pub fn decode_rasset(&self, bytes: &[u8]) -> Result<DecodedFormatPayload, AssetError> {
        let view = decode_rasset(bytes)?;
        self.decode_view(&view)
    }

    /// Decode bytes that are already a self-describing standard container.
    pub fn decode_self_describing(
        &self,
        format_id: &str,
        format_version: u32,
        bytes: &[u8],
    ) -> Result<DecodedFormatPayload, AssetError> {
        self.decode_payload(
            format_id,
            format_version,
            bytes,
            PayloadContainer::SelfDescribing,
        )
    }

    /// Decode arbitrary opaque bytes for a registered opaque format.
    pub fn decode_opaque(
        &self,
        format_id: &str,
        format_version: u32,
        bytes: &[u8],
    ) -> Result<DecodedFormatPayload, AssetError> {
        self.decode_payload(format_id, format_version, bytes, PayloadContainer::Opaque)
    }

    /// Wrap a decoded format payload with the semantic asset kind ID.
    pub(crate) fn with_kind(decoded: DecodedFormatPayload, kind_id: &str) -> DecodedAsset {
        DecodedAsset {
            kind_id: kind_id.to_string(),
            format_id: decoded.format_id,
            format_version: decoded.format_version,
            container: decoded.container,
            payload_size: decoded.payload_size,
            content_blake3: decoded.content_blake3,
            value: decoded.value,
        }
    }
}

/// Built-in semantic kind for arbitrary raw file bytes.
pub const RAW_FILE_KIND: &str = "resonate.file";
/// Built-in payload format for arbitrary raw file bytes.
pub const RAW_FILE_FORMAT: &str = "resonate.raw";
/// Built-in raw file format version.
pub const RAW_FILE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default)]
struct RawFileDecoder;

impl CookedPayloadDecoder for RawFileDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        Ok(Box::new(RawFile::new(payload.to_vec())))
    }
}

pub fn raw_file_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        RAW_FILE_FORMAT,
        RAW_FILE_FORMAT_VERSION,
        Arc::new(RawFileDecoder),
    )
    .with_container(PayloadContainer::Opaque)
    .with_canonical_extension("bin")
}

pub fn register_raw_file_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(raw_file_format_descriptor())
}
