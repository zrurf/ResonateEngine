use std::fs;
use std::path::Path;

use crate::AssetError;

/// Write `bytes` to `path` via a sibling temporary file and atomic rename.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), AssetError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| AssetError::Io {
            path: parent.display().to_string(),
            message: error.to_string(),
        })?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "asset.tmp".to_string());
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::write(&temp, bytes).map_err(|error| AssetError::Io {
        path: temp.display().to_string(),
        message: error.to_string(),
    })?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        });
    }
    Ok(())
}
