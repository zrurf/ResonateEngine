//! hostfxr ABI string encoding
//!
//! hostfxr uses `char_t` for API strings: UTF-16 (`wchar_t`) on Windows and
//! UTF-8 (`char`) elsewhere. Dynamic library loading and symbol resolution are
//! provided by `resonate-platform`; this module only handles the hostfxr ABI.

use std::path::Path;

use crate::ClrError;

#[cfg(windows)]
pub type HostChar = u16;
#[cfg(not(windows))]
pub type HostChar = std::ffi::c_char;

#[derive(Debug)]
pub enum HostString {
    #[cfg(windows)]
    Wide(Vec<u16>),
    #[cfg(not(windows))]
    Narrow(std::ffi::CString),
}

impl HostString {
    pub fn from_path(path: &Path) -> Result<Self, ClrError> {
        let absolute = std::path::absolute(path).map_err(|_| ClrError::InvalidPath {
            path: path.to_path_buf(),
        })?;
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let mut wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err(ClrError::InvalidPath {
                    path: path.to_path_buf(),
                });
            }
            wide.push(0);
            Ok(Self::Wide(wide))
        }
        #[cfg(not(windows))]
        {
            let text = absolute.to_str().ok_or_else(|| ClrError::InvalidPath {
                path: path.to_path_buf(),
            })?;
            let narrow = std::ffi::CString::new(text).map_err(|_| ClrError::InvalidPath {
                path: path.to_path_buf(),
            })?;
            Ok(Self::Narrow(narrow))
        }
    }

    pub fn from_text(text: &str) -> Result<Self, ClrError> {
        #[cfg(windows)]
        {
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            if wide.contains(&0) {
                return Err(ClrError::InvalidCString {
                    text: text.to_string(),
                });
            }
            wide.push(0);
            Ok(Self::Wide(wide))
        }
        #[cfg(not(windows))]
        {
            let narrow = std::ffi::CString::new(text).map_err(|_| ClrError::InvalidCString {
                text: text.to_string(),
            })?;
            Ok(Self::Narrow(narrow))
        }
    }

    pub fn as_ptr(&self) -> *const HostChar {
        #[cfg(windows)]
        {
            match self {
                Self::Wide(wide) => wide.as_ptr(),
            }
        }
        #[cfg(not(windows))]
        {
            match self {
                Self::Narrow(narrow) => narrow.as_ptr(),
            }
        }
    }
}
