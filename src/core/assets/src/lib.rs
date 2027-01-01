//! Asset identity, URIs, content hashing, read-only volumes, and chunk storage.

mod atomic;
mod blob_container;
mod blob_store;
mod cache;
mod catalog;
mod catalog_file;
mod chunk_store;
mod error;
mod format;
mod hash;
mod hot_reload;
mod identity;
mod kind;
mod loading;
mod pack;
mod rasset;
mod registry;
mod scope;
mod service;
mod store;
mod volume;

pub use blob_container::{
    BLOB_FORMAT_VERSION, BLOB_HEADER_LEN, BLOB_INDEX_ENTRY_LEN, BLOB_MAGIC, BlobBuilder, BlobEntry,
    ChunkLocation, EncodedBlob,
};
pub use blob_store::{BlobStore, BlobWrite};
pub use cache::{AssetCache, AssetCacheKey, CacheInsert};
pub use catalog::{
    AssetCatalog, AssetCatalogDiff, AssetChangeKind, AssetDependency, AssetDependencyKind,
    AssetRecord, CatalogCompatibility,
};
pub use catalog_file::{CATALOG_FORMAT_VERSION, CATALOG_MAGIC, CatalogFile};
pub use chunk_store::ChunkStore;
pub use error::AssetError;
pub use format::{
    AssetFormatDescriptor, AssetFormatRegistry, CookedPayloadDecoder, DecodedFormatPayload,
    DecodedPayload, RAW_FILE_FORMAT, RAW_FILE_FORMAT_VERSION, RAW_FILE_KIND,
    raw_file_format_descriptor, register_raw_file_format,
};
pub use hash::ContentHash;
pub use hot_reload::{
    AssetManifestInfo, BuilderCookConfig, CatalogReload, CookInvocation, CookOutput, CookPlan,
    HotReloadSession, HotReloadStep, ManifestIndex, ManifestJob, SourceChangeBatch,
    SourceFingerprint, SourceTracker, load_asset_manifest,
};
pub use identity::{AssetGuid, AssetUri};
pub use kind::{
    AssetKindDescriptor, AssetKindRegistry, raw_file_kind_descriptor, register_raw_file_kind,
    register_raw_file_types,
};
pub use loading::{AssetLoadRequest, AssetLoadState};
pub use pack::{Pack, PackBuilder, PackManifest};
pub use rasset::{
    DecodedAsset, PayloadContainer, RASSET_CONTAINER_FORMAT_VERSION, RASSET_FORMAT_ID_MAX_LEN,
    RASSET_HEADER_LEN, RASSET_MAGIC, RassetView, RawFile, decode_rasset, encode_rasset,
    is_reserved_builtin_id, validate_kind_id,
};
pub use registry::{AssetHandleTable, AssetId};
pub use scope::{AssetScope, AssetScopeId, AssetScopeState};
pub use service::{AssetService, MaterializedAsset};
pub use store::{CatalogRevision, ContentStore, LoadedAsset, MountId, ResolvedRecord};
pub use volume::{ContentVolume, MemoryVolume, RawVolume, VolumeCapabilities, validate_locator};
