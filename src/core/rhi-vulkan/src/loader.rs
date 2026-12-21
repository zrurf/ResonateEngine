//! Vulkan loader discovery and entry-point resolution through the platform
//! dynamic library abstraction.

use std::ffi::{CStr, c_void};
use std::mem::size_of;
use std::path::PathBuf;

use resonate_platform::DynamicLibrary;
use resonate_rhi::RhiError;

use crate::ffi::{PFN_vkGetInstanceProcAddr, VkInstance};

pub(crate) struct VulkanLibrary {
    library: DynamicLibrary,
    get_instance_proc_addr: PFN_vkGetInstanceProcAddr,
}

impl std::fmt::Debug for VulkanLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VulkanLibrary")
            .field("path", &self.library.path())
            .finish_non_exhaustive()
    }
}

fn loader_candidates() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["vulkan-1.dll"]
    }
    #[cfg(target_os = "macos")]
    {
        &["libvulkan.1.dylib", "libvulkan.dylib", "libMoltenVK.dylib"]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        &["libvulkan.so.1", "libvulkan.so"]
    }
    #[cfg(not(any(windows, unix)))]
    {
        &[]
    }
}

impl VulkanLibrary {
    pub(crate) fn load() -> Result<Self, RhiError> {
        let candidates = loader_candidates();
        if candidates.is_empty() {
            return Err(RhiError::BackendUnavailable(
                "Vulkan loader is not supported on this target".to_string(),
            ));
        }
        let mut attempts = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            match DynamicLibrary::open(PathBuf::from(candidate)) {
                Ok(library) => {
                    // SAFETY: the symbol has the Vulkan loader entry-point signature.
                    let get_instance_proc_addr = unsafe {
                        library.symbol::<PFN_vkGetInstanceProcAddr>(c"vkGetInstanceProcAddr")
                    }
                    .map_err(|error| {
                        RhiError::BackendUnavailable(format!(
                            "Vulkan loader '{}' does not export vkGetInstanceProcAddr: {error}",
                            library.path().display()
                        ))
                    })?;
                    return Ok(Self {
                        library,
                        get_instance_proc_addr,
                    });
                }
                Err(error) => attempts.push(format!("{candidate}: {error}")),
            }
        }
        Err(RhiError::BackendUnavailable(format!(
            "Vulkan loader could not be loaded ({})",
            attempts.join("; ")
        )))
    }

    pub(crate) fn get_instance_proc_addr(&self) -> PFN_vkGetInstanceProcAddr {
        self.get_instance_proc_addr
    }

    pub(crate) fn loader_version(&self) -> u32 {
        let Some(raw) = self.global_raw(c"vkEnumerateInstanceVersion") else {
            return crate::ffi::VK_API_VERSION_1_0;
        };
        if size_of::<crate::ffi::PFN_vkEnumerateInstanceVersion>() != size_of::<*const c_void>() {
            return crate::ffi::VK_API_VERSION_1_0;
        }
        // SAFETY: the loader exported vkEnumerateInstanceVersion at the
        // expected entry point; the function writes the loader API version.
        let function: crate::ffi::PFN_vkEnumerateInstanceVersion =
            unsafe { std::mem::transmute_copy(&raw) };
        let mut version = 0u32;
        // SAFETY: `version` is a valid out-pointer.
        let result = unsafe { function(&mut version) };
        if result == crate::ffi::VK_SUCCESS && version != 0 {
            version
        } else {
            crate::ffi::VK_API_VERSION_1_0
        }
    }

    fn global_raw(&self, name: &CStr) -> Option<*const c_void> {
        // SAFETY: `get_instance_proc_addr` is a valid loader entry point;
        // a null instance queries global commands.
        let raw = unsafe { (self.get_instance_proc_addr)(std::ptr::null_mut(), name.as_ptr()) };
        if raw.is_null() { None } else { Some(raw) }
    }

    pub(crate) unsafe fn global_function<T: Copy>(&self, name: &CStr) -> Result<T, RhiError> {
        let Some(raw) = self.global_raw(name) else {
            return Err(RhiError::BackendUnavailable(format!(
                "Vulkan global entry point '{}' was not found",
                name.to_string_lossy()
            )));
        };
        if size_of::<T>() != size_of::<*const c_void>() {
            return Err(RhiError::BackendInitFailed(
                "Vulkan entry point size mismatch".to_string(),
            ));
        }
        // SAFETY: caller guarantees `T` is the exact Vulkan function pointer type.
        Ok(unsafe { std::mem::transmute_copy::<*const c_void, T>(&raw) })
    }

    pub(crate) unsafe fn instance_function<T: Copy>(
        &self,
        instance: VkInstance,
        name: &CStr,
    ) -> Result<T, RhiError> {
        // SAFETY: `instance` is a live VkInstance created by this loader.
        let raw = unsafe { (self.get_instance_proc_addr)(instance, name.as_ptr()) };
        if raw.is_null() {
            return Err(RhiError::BackendInitFailed(format!(
                "Vulkan instance entry point '{}' was not found",
                name.to_string_lossy()
            )));
        }
        if size_of::<T>() != size_of::<*const c_void>() {
            return Err(RhiError::BackendInitFailed(
                "Vulkan entry point size mismatch".to_string(),
            ));
        }
        // SAFETY: caller guarantees `T` is the exact Vulkan function pointer type.
        Ok(unsafe { std::mem::transmute_copy::<*const c_void, T>(&raw) })
    }
}
