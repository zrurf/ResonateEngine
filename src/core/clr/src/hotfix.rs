//! Differential update-unit manifest parsing and verification.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::ClrError;

/// Differential assembly manifest verified by the host before loading.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUnitManifest {
    pub base_build_id: String,
    pub contract_abi_version: u32,
    pub target_platform: String,
    pub assembly: String,
    pub assembly_blake3: String,
    pub units: Vec<UpdateUnitManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUnitManifestEntry {
    pub unit_id: u64,
    pub type_name: String,
}

/// Expected host-side values checked against a differential manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateUnitManifestVerifier<'a> {
    pub base_build_id: &'a str,
    pub contract_abi_version: u32,
    pub target_platform: Option<&'a str>,
    pub unit_id: u64,
    pub type_name: Option<&'a str>,
}

/// Verified load instruction passed to the managed collectible ALC loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedUpdateUnit {
    pub unit_id: u64,
    pub assembly_path: PathBuf,
    pub type_name: String,
    pub base_build_id: String,
    pub assembly_blake3: String,
}

/// Parse and verify a differential manifest against host expectations and the
/// actual assembly bytes (BLAKE3-256 content hash).
pub fn verify_update_unit_manifest(
    manifest_path: &Path,
    assembly_path: &Path,
    verifier: &UpdateUnitManifestVerifier<'_>,
) -> Result<ValidatedUpdateUnit, ClrError> {
    let text =
        fs::read_to_string(manifest_path).map_err(|error| ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: format!("read failed: {error}"),
        })?;
    let manifest: UpdateUnitManifest =
        serde_json::from_str(&text).map_err(|error| ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: format!("parse failed: {error}"),
        })?;
    if manifest.base_build_id.is_empty() {
        return Err(ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: "base_build_id must not be empty".to_string(),
        });
    }
    if manifest.base_build_id != verifier.base_build_id {
        return Err(ClrError::UpdateManifestMismatch {
            path: manifest_path.to_path_buf(),
            field: "base_build_id",
            expected: verifier.base_build_id.to_string(),
            actual: manifest.base_build_id,
        });
    }
    if manifest.contract_abi_version != verifier.contract_abi_version {
        return Err(ClrError::UpdateManifestMismatch {
            path: manifest_path.to_path_buf(),
            field: "contract_abi_version",
            expected: verifier.contract_abi_version.to_string(),
            actual: manifest.contract_abi_version.to_string(),
        });
    }
    if let Some(expected_platform) = verifier.target_platform
        && manifest.target_platform != "any"
        && manifest.target_platform != expected_platform
    {
        return Err(ClrError::UpdateManifestMismatch {
            path: manifest_path.to_path_buf(),
            field: "target_platform",
            expected: expected_platform.to_string(),
            actual: manifest.target_platform,
        });
    }
    if !is_single_file_name(&manifest.assembly) {
        return Err(ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: format!(
                "assembly must be a plain file name, got '{}'",
                manifest.assembly
            ),
        });
    }
    let actual_name = assembly_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if actual_name != manifest.assembly {
        return Err(ClrError::UpdateManifestMismatch {
            path: manifest_path.to_path_buf(),
            field: "assembly",
            expected: manifest.assembly,
            actual: actual_name.to_string(),
        });
    }
    if manifest.assembly_blake3.is_empty() {
        return Err(ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: "assembly_blake3 must not be empty".to_string(),
        });
    }
    let bytes = fs::read(assembly_path).map_err(|error| ClrError::UpdateManifestInvalid {
        path: manifest_path.to_path_buf(),
        reason: format!("assembly read failed: {error}"),
    })?;
    let computed = blake3::hash(&bytes).to_hex().to_string();
    if !computed.eq_ignore_ascii_case(&manifest.assembly_blake3) {
        return Err(ClrError::UpdateAssemblyHashMismatch {
            path: assembly_path.to_path_buf(),
            expected: manifest.assembly_blake3,
            actual: computed,
        });
    }
    let entry = manifest
        .units
        .iter()
        .find(|entry| entry.unit_id == verifier.unit_id)
        .ok_or_else(|| ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: format!("unit id {} is not listed in the manifest", verifier.unit_id),
        })?;
    if entry.type_name.is_empty() {
        return Err(ClrError::UpdateManifestInvalid {
            path: manifest_path.to_path_buf(),
            reason: "unit type_name must not be empty".to_string(),
        });
    }
    if let Some(expected_type) = verifier.type_name
        && entry.type_name != expected_type
    {
        return Err(ClrError::UpdateManifestMismatch {
            path: manifest_path.to_path_buf(),
            field: "type_name",
            expected: expected_type.to_string(),
            actual: entry.type_name.clone(),
        });
    }
    Ok(ValidatedUpdateUnit {
        unit_id: entry.unit_id,
        assembly_path: assembly_path.to_path_buf(),
        type_name: entry.type_name.clone(),
        base_build_id: manifest.base_build_id,
        assembly_blake3: manifest.assembly_blake3,
    })
}

fn is_single_file_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}
