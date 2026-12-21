//! Minimal CoreCLR managed host using hostfxr
//!
//! Initializes the .NET runtime for a base GameAssembly runtimeconfig and
//! binds `[UnmanagedCallersOnly]` entry points. Dynamic library loading is
//! provided by `resonate-platform`. The runtime and hostfxr module remain
//! loaded for the lifetime of the process because CoreCLR cannot be unloaded.

mod abi;
mod error;
mod hotfix;

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;

use resonate_platform::DynamicLibrary;

use abi::{HostChar, HostString};
pub use error::ClrError;
pub use hotfix::{
    UpdateUnitManifest, UpdateUnitManifestEntry, UpdateUnitManifestVerifier, ValidatedUpdateUnit,
    verify_update_unit_manifest,
};

/// `HOSTFXR_GET_RUNTIME_DELEGATE` value for `load_assembly_and_get_function_pointer`.
const HDT_LOAD_ASSEMBLY_AND_GET_FUNCTION_POINTER: i32 = 5;

/// Special delegate type marker documented by hostfxr for `[UnmanagedCallersOnly]` methods.
const UNMANAGEDCALLERSONLY_METHOD: *const HostChar = -1isize as *const HostChar;

type InitializeForRuntimeConfigFn =
    unsafe extern "system" fn(*const HostChar, *const c_void, *mut *mut c_void) -> i32;
type InitializeForDotnetCommandLineFn =
    unsafe extern "system" fn(i32, *const *const HostChar, *const c_void, *mut *mut c_void) -> i32;
type GetRuntimeDelegateFn = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;
type CloseHostFxrFn = unsafe extern "system" fn(*mut c_void) -> i32;
type LoadAssemblyAndGetFunctionPointerFn = unsafe extern "system" fn(
    *const HostChar,
    *const HostChar,
    *const HostChar,
    *const HostChar,
    *mut c_void,
    *mut *mut c_void,
) -> i32;

/// Where the selected hostfxr library came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFxrSource {
    Explicit,
    Bundled,
    Environment,
    Installed,
}

/// Runtime discovery configuration for `CoreClrHost`.
#[derive(Debug, Clone)]
pub struct CoreClrHostConfig {
    runtime_config: PathBuf,
    hostfxr_path: Option<PathBuf>,
    bundled_root: Option<PathBuf>,
    allow_installed_runtime: bool,
    entry_assembly: Option<PathBuf>,
}

impl CoreClrHostConfig {
    /// Development/tool configuration using an installed .NET runtime.
    pub fn installed(runtime_config: impl Into<PathBuf>) -> Self {
        Self {
            runtime_config: runtime_config.into(),
            hostfxr_path: None,
            bundled_root: None,
            allow_installed_runtime: true,
            entry_assembly: None,
        }
    }

    /// Release configuration using a bundled runtime located under `bundled_root`.
    ///
    /// Installed system runtimes are not used as a fallback unless
    /// [`Self::with_installed_fallback`] enables it.
    pub fn bundled(runtime_config: impl Into<PathBuf>, bundled_root: impl Into<PathBuf>) -> Self {
        Self {
            runtime_config: runtime_config.into(),
            hostfxr_path: None,
            bundled_root: Some(bundled_root.into()),
            allow_installed_runtime: false,
            entry_assembly: None,
        }
    }

    /// Use an explicit hostfxr library path, bypassing discovery.
    pub fn with_hostfxr_path(mut self, hostfxr_path: impl Into<PathBuf>) -> Self {
        self.hostfxr_path = Some(hostfxr_path.into());
        self
    }

    /// Allow falling back to `RESONATE_HOSTFXR`/installed runtimes when bundled
    /// candidates are absent.
    pub fn with_installed_fallback(mut self, allow: bool) -> Self {
        self.allow_installed_runtime = allow;
        self
    }

    /// Override the entry assembly used for self-contained command-line
    /// initialization. By default `<name>.runtimeconfig.json` derives
    /// `<name>.dll` in the same directory.
    pub fn with_entry_assembly(mut self, entry_assembly: impl Into<PathBuf>) -> Self {
        self.entry_assembly = Some(entry_assembly.into());
        self
    }

    pub fn runtime_config(&self) -> &Path {
        &self.runtime_config
    }

    pub fn hostfxr_path(&self) -> Option<&Path> {
        self.hostfxr_path.as_deref()
    }

    pub fn bundled_root(&self) -> Option<&Path> {
        self.bundled_root.as_deref()
    }

    pub fn allows_installed_runtime(&self) -> bool {
        self.allow_installed_runtime
    }

    pub fn entry_assembly(&self) -> Option<&Path> {
        self.entry_assembly.as_deref()
    }

    /// Resolve the hostfxr library path according to this configuration.
    ///
    /// Order: explicit path → bundled root candidates → optional
    /// `RESONATE_HOSTFXR`/installed runtime discovery.
    pub fn resolve_hostfxr(&self) -> Result<(PathBuf, HostFxrSource), ClrError> {
        let mut searched = Vec::new();
        if let Some(path) = &self.hostfxr_path {
            searched.push(path.clone());
            if path.is_file() {
                return Ok((path.clone(), HostFxrSource::Explicit));
            }
            return Err(ClrError::HostFxrNotFound {
                searched: format_searched(&searched),
            });
        }

        let library_name = resonate_platform::native_library_filename("hostfxr");
        if let Some(root) = &self.bundled_root {
            let candidates = bundled_candidates(root, &library_name);
            for candidate in &candidates {
                searched.push(candidate.clone());
                if candidate.is_file() {
                    return Ok((candidate.clone(), HostFxrSource::Bundled));
                }
            }
        }

        if self.allow_installed_runtime {
            if let Some(override_path) = std::env::var_os("RESONATE_HOSTFXR") {
                let path = PathBuf::from(override_path);
                searched.push(path.clone());
                if path.is_file() {
                    return Ok((path, HostFxrSource::Environment));
                }
            }
            let mut installed_searched = Vec::new();
            if let Some(path) = find_installed_hostfxr(&mut installed_searched) {
                return Ok((path, HostFxrSource::Installed));
            }
            searched.extend(installed_searched);
        }

        Err(ClrError::HostFxrNotFound {
            searched: format_searched(&searched),
        })
    }
}

fn bundled_candidates(root: &Path, library_name: &str) -> Vec<PathBuf> {
    let mut candidates = vec![
        root.join(library_name),
        root.join("runtime").join(library_name),
    ];
    let fxr_root = root.join("host").join("fxr");
    if let Ok(entries) = std::fs::read_dir(&fxr_root) {
        let mut versioned: Vec<(Vec<u32>, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let candidate = entry.path().join(library_name);
                if candidate.is_file() {
                    let key = version_key(&entry.file_name().to_string_lossy());
                    Some((key, candidate))
                } else {
                    None
                }
            })
            .collect();
        versioned.sort_by(|left, right| right.0.cmp(&left.0));
        candidates.extend(versioned.into_iter().map(|(_, path)| path));
    }
    candidates
}

fn format_searched(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn default_dotnet_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(program_files).join("dotnet"));
    }
    if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(program_files_x86).join("dotnet"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".dotnet"));
    }
    roots.push(PathBuf::from("/usr/share/dotnet"));
    roots.push(PathBuf::from("/usr/local/share/dotnet"));
    roots
}

fn find_installed_hostfxr(searched: &mut Vec<PathBuf>) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = std::env::var_os("DOTNET_ROOT") {
        roots.push(PathBuf::from(root));
    }
    roots.extend(default_dotnet_roots());
    let library_name = resonate_platform::native_library_filename("hostfxr");

    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots {
        let fxr_root = root.join("host").join("fxr");
        searched.push(fxr_root.clone());
        let Ok(entries) = std::fs::read_dir(&fxr_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let version_dir = entry.path();
            let candidate = version_dir.join(&library_name);
            if !candidate.is_file() {
                continue;
            }
            let key = version_key(&entry.file_name().to_string_lossy());
            let replace = best.as_ref().is_none_or(|(best_key, _)| key > *best_key);
            if replace {
                best = Some((key, candidate));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Locate a usable `hostfxr` library without loading it.
pub fn discover_hostfxr() -> Result<PathBuf, ClrError> {
    if let Some(override_path) = std::env::var_os("RESONATE_HOSTFXR") {
        let path = PathBuf::from(override_path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(ClrError::HostFxrNotFound {
            searched: format!("RESONATE_HOSTFXR={}", path.display()),
        });
    }
    let mut searched = Vec::new();
    find_installed_hostfxr(&mut searched).ok_or_else(|| ClrError::HostFxrNotFound {
        searched: format_searched(&searched),
    })
}

fn version_key(name: &str) -> Vec<u32> {
    let mut numbers = Vec::new();
    let mut current = 0u32;
    let mut in_number = false;
    for ch in name.chars() {
        if let Some(digit) = ch.to_digit(10) {
            current = current.saturating_mul(10).saturating_add(digit);
            in_number = true;
        } else if in_number {
            numbers.push(current);
            current = 0;
            in_number = false;
        }
    }
    if in_number {
        numbers.push(current);
    }
    numbers
}

enum InitMode {
    RuntimeConfig,
    SelfContained { entry_assembly: PathBuf },
}

fn resolve_init_mode(config: &CoreClrHostConfig) -> Result<InitMode, ClrError> {
    if !runtime_config_is_self_contained(config.runtime_config())? {
        if config.bundled_root().is_some() && !config.allows_installed_runtime() {
            return Err(ClrError::RuntimeConfigInvalid {
                path: config.runtime_config().to_path_buf(),
                message: "bundled runtime requires a self-contained runtimeconfig with includedFrameworks".to_string(),
            });
        }
        return Ok(InitMode::RuntimeConfig);
    }
    let entry_assembly = match config.entry_assembly() {
        Some(path) => path.to_path_buf(),
        None => derive_entry_assembly(config.runtime_config()).ok_or_else(|| {
            ClrError::RuntimeConfigInvalid {
                path: config.runtime_config().to_path_buf(),
                message: "cannot derive entry assembly from runtimeconfig name".to_string(),
            }
        })?,
    };
    if !entry_assembly.is_file() {
        return Err(ClrError::EntryAssemblyNotFound {
            path: entry_assembly,
        });
    }
    Ok(InitMode::SelfContained { entry_assembly })
}

fn runtime_config_is_self_contained(runtime_config: &Path) -> Result<bool, ClrError> {
    let text = std::fs::read_to_string(runtime_config).map_err(|error| {
        ClrError::RuntimeConfigReadFailed {
            path: runtime_config.to_path_buf(),
            message: error.to_string(),
        }
    })?;
    let document: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| ClrError::RuntimeConfigInvalid {
            path: runtime_config.to_path_buf(),
            message: error.to_string(),
        })?;
    Ok(document
        .get("runtimeOptions")
        .and_then(|options| options.get("includedFrameworks"))
        .and_then(|frameworks| frameworks.as_array())
        .is_some_and(|frameworks| !frameworks.is_empty()))
}

fn derive_entry_assembly(runtime_config: &Path) -> Option<PathBuf> {
    let file_name = runtime_config.file_name()?.to_str()?;
    let stem = file_name.strip_suffix(".runtimeconfig.json")?;
    Some(runtime_config.with_file_name(format!("{stem}.dll")))
}

/// Process-scoped CoreCLR host bound to a runtimeconfig.
pub struct CoreClrHost {
    _library: &'static DynamicLibrary,
    load_assembly_and_get_function_pointer: LoadAssemblyAndGetFunctionPointerFn,
    hostfxr_path: PathBuf,
    runtime_config: PathBuf,
    source: HostFxrSource,
}

impl std::fmt::Debug for CoreClrHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreClrHost")
            .field("hostfxr_path", &self.hostfxr_path)
            .field("runtime_config", &self.runtime_config)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

// SAFETY: CoreCLR hosting APIs and the loaded runtime delegate are safe to use
// from multiple threads once initialized; per-callback data races remain the
// caller's responsibility.
unsafe impl Send for CoreClrHost {}
unsafe impl Sync for CoreClrHost {}

impl CoreClrHost {
    /// Initialize CoreCLR from a runtimeconfig using an installed runtime.
    pub fn initialize(runtime_config: &Path) -> Result<Self, ClrError> {
        let config = CoreClrHostConfig::installed(runtime_config);
        Self::initialize_with_config(&config)
    }

    /// Initialize CoreCLR from a bundled runtime root.
    pub fn initialize_bundled(
        runtime_config: &Path,
        bundled_root: &Path,
    ) -> Result<Self, ClrError> {
        let config = CoreClrHostConfig::bundled(runtime_config, bundled_root);
        Self::initialize_with_config(&config)
    }

    /// Initialize CoreCLR using an explicit hostfxr library path.
    pub fn initialize_with_hostfxr(
        hostfxr_path: &Path,
        runtime_config: &Path,
    ) -> Result<Self, ClrError> {
        let config = CoreClrHostConfig::installed(runtime_config).with_hostfxr_path(hostfxr_path);
        Self::initialize_with_config(&config)
    }

    /// Initialize CoreCLR using a resolved discovery configuration.
    pub fn initialize_with_config(config: &CoreClrHostConfig) -> Result<Self, ClrError> {
        if !config.runtime_config().is_file() {
            return Err(ClrError::RuntimeConfigNotFound {
                path: config.runtime_config().to_path_buf(),
            });
        }
        let (hostfxr_path, source) = config.resolve_hostfxr()?;
        let mode = resolve_init_mode(config)?;
        Self::initialize_impl(&hostfxr_path, config.runtime_config(), source, &mode)
    }

    fn initialize_impl(
        hostfxr_path: &Path,
        runtime_config: &Path,
        source: HostFxrSource,
        mode: &InitMode,
    ) -> Result<Self, ClrError> {
        let library = DynamicLibrary::open(hostfxr_path)?;
        let initialize_runtime_config: InitializeForRuntimeConfigFn =
            unsafe { library.symbol(c"hostfxr_initialize_for_runtime_config")? };
        let initialize_command_line: InitializeForDotnetCommandLineFn =
            unsafe { library.symbol(c"hostfxr_initialize_for_dotnet_command_line")? };
        let get_delegate: GetRuntimeDelegateFn =
            unsafe { library.symbol(c"hostfxr_get_runtime_delegate")? };
        let close: CloseHostFxrFn = unsafe { library.symbol(c"hostfxr_close")? };

        let mut context: *mut c_void = ptr::null_mut();
        let runtime_config_host = HostString::from_path(runtime_config)?;
        let initialize_result = match mode {
            InitMode::RuntimeConfig => unsafe {
                initialize_runtime_config(runtime_config_host.as_ptr(), ptr::null(), &mut context)
            },
            InitMode::SelfContained { entry_assembly } => {
                let entry_host = HostString::from_path(entry_assembly)?;
                let argv = [entry_host.as_ptr()];
                unsafe { initialize_command_line(1, argv.as_ptr(), ptr::null(), &mut context) }
            }
        };
        if initialize_result < 0 || context.is_null() {
            return Err(ClrError::InitializationFailed {
                code: initialize_result,
            });
        }

        let mut delegate: *mut c_void = ptr::null_mut();
        let delegate_result = unsafe {
            get_delegate(
                context,
                HDT_LOAD_ASSEMBLY_AND_GET_FUNCTION_POINTER,
                &mut delegate,
            )
        };
        let close_result = unsafe { close(context) };
        if delegate_result < 0 || delegate.is_null() {
            return Err(ClrError::DelegateFailed {
                code: delegate_result,
                close_code: close_result,
            });
        }
        let load_assembly_fn: LoadAssemblyAndGetFunctionPointerFn =
            unsafe { std::mem::transmute_copy(&delegate) };

        Ok(Self {
            _library: library.leak(),
            load_assembly_and_get_function_pointer: load_assembly_fn,
            hostfxr_path: hostfxr_path.to_path_buf(),
            runtime_config: runtime_config.to_path_buf(),
            source,
        })
    }

    pub fn hostfxr_path(&self) -> &Path {
        &self.hostfxr_path
    }

    pub fn runtime_config(&self) -> &Path {
        &self.runtime_config
    }

    pub fn source(&self) -> HostFxrSource {
        self.source
    }

    /// Bind an `[UnmanagedCallersOnly]` method to a raw function pointer.
    ///
    /// # Safety
    /// `F` must exactly match the unmanaged signature of the target managed
    /// method, including calling convention and pointer lifetimes.
    pub unsafe fn bind_unmanaged<F: Copy>(
        &self,
        assembly_path: &Path,
        type_name: &str,
        method_name: &str,
    ) -> Result<F, ClrError> {
        let assembly_host = HostString::from_path(assembly_path)?;
        let type_host = HostString::from_text(type_name)?;
        let method_host = HostString::from_text(method_name)?;
        let mut function: *mut c_void = ptr::null_mut();
        let result = unsafe {
            (self.load_assembly_and_get_function_pointer)(
                assembly_host.as_ptr(),
                type_host.as_ptr(),
                method_host.as_ptr(),
                UNMANAGEDCALLERSONLY_METHOD,
                ptr::null_mut(),
                &mut function,
            )
        };
        if result < 0 || function.is_null() {
            return Err(ClrError::FunctionLoadFailed {
                code: result,
                assembly: assembly_path.to_path_buf(),
                type_name: type_name.to_string(),
                method_name: method_name.to_string(),
            });
        }
        if std::mem::size_of::<F>() != std::mem::size_of::<*mut c_void>() {
            return Err(ClrError::InvalidFunctionPointerType);
        }
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&function) })
    }
}
