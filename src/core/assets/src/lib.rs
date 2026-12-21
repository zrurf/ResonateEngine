//! Asset identity, URIs, content hashing, read-only volumes, and chunk storage.

mod cache;
mod catalog;
mod chunk_store;
mod error;
mod hash;
mod identity;
mod kind;
mod loading;
mod pack;
mod registry;
mod scope;
mod store;
mod volume;

pub use cache::{AssetCache, AssetCacheKey, CacheInsert};
pub use catalog::{
    AssetCatalog, AssetDependency, AssetDependencyKind, AssetRecord, CatalogCompatibility,
};
pub use chunk_store::ChunkStore;
pub use error::AssetError;
pub use hash::ContentHash;
pub use identity::{AssetGuid, AssetUri};
pub use kind::{AssetKindDescriptor, AssetKindRegistry};
pub use loading::{AssetLoadRequest, AssetLoadState};
pub use pack::{Pack, PackBuilder, PackManifest};
pub use registry::{AssetHandleTable, AssetId};
pub use scope::{AssetScope, AssetScopeId, AssetScopeState};
pub use store::{ContentStore, LoadedAsset, MountId, ResolvedRecord};
pub use volume::{ContentVolume, MemoryVolume, RawVolume, VolumeCapabilities, validate_locator};
