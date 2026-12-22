//! Self-describing image container assets.
//!
//! PNG already carries its own signature, chunk structure, versioned IHDR and
//! CRC integrity, so it is stored directly without a `.rasset` shell and routed
//! through the shared `AssetRecord.kind`/kind registry.

mod png;

pub use png::{
    COOKED_PNG_FORMAT, COOKED_PNG_FORMAT_VERSION, COOKED_PNG_KIND, PNG_SIGNATURE, PngColorType,
    PngError, PngImage, PngPayloadDecoder, png_format_descriptor, png_kind_descriptor,
    register_png_format, register_png_kind,
};
