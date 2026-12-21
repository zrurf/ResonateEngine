//! Native dynamic library loading behind the platform contract

use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};

use crate::PlatformError;

/// A loaded native library; unloads on drop unless leaked for process lifetime.
pub struct DynamicLibrary {
    inner: imp::LibraryHandle,
    path: PathBuf,
}

impl std::fmt::Debug for DynamicLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicLibrary")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl DynamicLibrary {
    /// Load a native library from a platform path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PlatformError> {
        let path = path.as_ref().to_path_buf();
        let inner = imp::open(&path)?;
        Ok(Self { inner, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Resolve a raw symbol pointer by its NUL-terminated name.
    ///
    /// # Safety
    /// The returned address is only valid while this library remains loaded;
    /// interpreting it as a typed function pointer is the caller's responsibility.
    pub unsafe fn raw_symbol(&self, name: &CStr) -> Result<*mut c_void, PlatformError> {
        unsafe { imp::symbol(&self.inner, &self.path, name) }
    }

    /// Resolve a symbol and reinterpret it as a pointer-sized `T` (for example
    /// an `extern "system" fn` type).
    ///
    /// # Safety
    /// `T` must be the exact function pointer type (including calling
    /// convention) expected at the symbol address.
    pub unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Result<T, PlatformError> {
        let raw = unsafe { self.raw_symbol(name)? };
        if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() {
            return Err(PlatformError::InvalidSymbolType {
                symbol: name.to_string_lossy().into_owned(),
            });
        }
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&raw) })
    }

    /// Keep the library loaded for the remainder of the process lifetime.
    pub fn leak(self) -> &'static Self {
        Box::leak(Box::new(self))
    }
}

/// Build the platform file name for a native library base name such as `hostfxr`.
pub fn native_library_filename(base: &str) -> String {
    #[cfg(windows)]
    {
        format!("{base}.dll")
    }
    #[cfg(target_os = "macos")]
    {
        format!("lib{base}.dylib")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        format!("lib{base}.so")
    }
    #[cfg(not(any(windows, unix)))]
    {
        format!("{base}.dll")
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{CStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    use crate::PlatformError;

    #[derive(Debug)]
    pub struct LibraryHandle {
        module: HMODULE,
    }

    pub fn open(path: &Path) -> Result<LibraryHandle, PlatformError> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(PlatformError::InvalidLibraryPath {
                path: path.to_path_buf(),
            });
        }
        let mut terminated = wide;
        terminated.push(0);
        // SAFETY: `terminated` is a NUL-terminated UTF-16 path.
        let module = unsafe { LoadLibraryW(terminated.as_ptr()) };
        if module.is_null() {
            return Err(PlatformError::LibraryLoadFailed {
                path: path.to_path_buf(),
                message: std::io::Error::last_os_error().to_string(),
            });
        }
        Ok(LibraryHandle { module })
    }

    pub unsafe fn symbol(
        handle: &LibraryHandle,
        library_path: &Path,
        name: &CStr,
    ) -> Result<*mut c_void, PlatformError> {
        // SAFETY: module handle is live and `name` is NUL-terminated.
        let symbol = unsafe { GetProcAddress(handle.module, name.as_ptr().cast()) };
        match symbol {
            Some(symbol) => Ok(symbol as *const () as *mut c_void),
            None => Err(PlatformError::SymbolNotFound {
                library: library_path.to_path_buf(),
                symbol: name.to_string_lossy().into_owned(),
            }),
        }
    }

    impl Drop for LibraryHandle {
        fn drop(&mut self) {
            // SAFETY: module handle came from LoadLibraryW and is not used after drop.
            unsafe {
                FreeLibrary(self.module);
            }
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::{CStr, CString, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use crate::PlatformError;

    #[derive(Debug)]
    pub struct LibraryHandle {
        handle: *mut c_void,
    }

    // SAFETY: dlopen handles are process-level resources; symbol lookup and
    // close are internally synchronized by the platform loader.
    unsafe impl Send for LibraryHandle {}
    unsafe impl Sync for LibraryHandle {}

    fn last_dlerror() -> String {
        // SAFETY: dlerror returns a thread-local NUL-terminated string or null.
        let error = unsafe { libc::dlerror() };
        if error.is_null() {
            "unknown dynamic loader error".to_string()
        } else {
            // SAFETY: non-null pointer returned by dlerror is a valid C string.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        }
    }

    pub fn open(path: &Path) -> Result<LibraryHandle, PlatformError> {
        let path_c = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            PlatformError::InvalidLibraryPath {
                path: path.to_path_buf(),
            }
        })?;
        // SAFETY: path_c is NUL-terminated; flags keep symbols local to this handle.
        let handle = unsafe { libc::dlopen(path_c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(PlatformError::LibraryLoadFailed {
                path: path.to_path_buf(),
                message: last_dlerror(),
            });
        }
        Ok(LibraryHandle { handle })
    }

    pub unsafe fn symbol(
        handle: &LibraryHandle,
        library_path: &Path,
        name: &CStr,
    ) -> Result<*mut c_void, PlatformError> {
        // Clear any stale error before resolving the symbol.
        // SAFETY: dlerror has no preconditions and returns a thread-local error string.
        unsafe {
            libc::dlerror();
        }
        // SAFETY: handle is live and name is NUL-terminated.
        let symbol = unsafe { libc::dlsym(handle.handle, name.as_ptr()) };
        // SAFETY: dlerror returns null when no loader error occurred.
        let error = unsafe { libc::dlerror() };
        if !error.is_null() || symbol.is_null() {
            return Err(PlatformError::SymbolNotFound {
                library: library_path.to_path_buf(),
                symbol: name.to_string_lossy().into_owned(),
            });
        }
        Ok(symbol)
    }

    impl Drop for LibraryHandle {
        fn drop(&mut self) {
            // SAFETY: handle came from dlopen and is not used after drop.
            unsafe {
                libc::dlclose(self.handle);
            }
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use std::ffi::{CStr, c_void};
    use std::path::Path;

    use crate::PlatformError;

    #[derive(Debug)]
    pub struct LibraryHandle;

    pub fn open(_path: &Path) -> Result<LibraryHandle, PlatformError> {
        Err(PlatformError::UnsupportedPlatform {
            capability: "dynamic library loading",
        })
    }

    pub unsafe fn symbol(
        _handle: &LibraryHandle,
        _library_path: &Path,
        _name: &CStr,
    ) -> Result<*mut c_void, PlatformError> {
        Err(PlatformError::UnsupportedPlatform {
            capability: "dynamic library symbol lookup",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_library_returns_load_error() {
        let error = DynamicLibrary::open("definitely-missing-resonate-library")
            .expect_err("missing library should fail");
        assert!(matches!(error, PlatformError::LibraryLoadFailed { .. }));
    }

    #[cfg(windows)]
    #[test]
    fn loads_windows_system_library_and_resolves_symbols() {
        let library = DynamicLibrary::open("kernel32.dll").expect("kernel32 should load");
        let get_pid: unsafe extern "system" fn() -> u32 = unsafe {
            library
                .symbol(c"GetCurrentProcessId")
                .expect("GetCurrentProcessId should resolve")
        };
        // SAFETY: GetCurrentProcessId has no preconditions.
        assert!(unsafe { get_pid() } > 0);
        let error = unsafe {
            library
                .symbol::<unsafe extern "system" fn()>(c"ResonateMissingSymbol")
                .expect_err("missing symbol should fail")
        };
        assert!(matches!(error, PlatformError::SymbolNotFound { .. }));
    }
}
