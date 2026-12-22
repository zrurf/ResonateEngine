//! Vulkan instance creation, physical adapter enumeration, and backend
//! registration.

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::Arc;

use resonate_rhi::{
    AdapterInfo, BackendDevice, BackendInstance, BackendKind, BindlessCaps,
    DepthStencilResolveCaps, DepthStencilResolveModeSet, DeviceCaps, DeviceDesc, DeviceType,
    FormatFeatureSet, FormatFeatures, Instance, InstanceDesc, QueueSupport, RhiError, SampleCounts,
    TextureFormat,
};

#[cfg(target_os = "android")]
use crate::ffi::PFN_vkCreateAndroidSurfaceKHR;
#[cfg(windows)]
use crate::ffi::PFN_vkCreateWin32SurfaceKHR;
use crate::ffi::{
    CORE_FEATURE_PIPELINE_STATISTICS_QUERY, CORE_FEATURE_SAMPLER_ANISOTROPY,
    CORE_FEATURE_TEXTURE_COMPRESSION_BC, PFN_vkCreateDebugUtilsMessengerEXT, PFN_vkCreateDevice,
    PFN_vkCreateInstance, PFN_vkDestroyDebugUtilsMessengerEXT, PFN_vkDestroyInstance,
    PFN_vkDestroySurfaceKHR, PFN_vkEnumerateDeviceExtensionProperties,
    PFN_vkEnumerateInstanceExtensionProperties, PFN_vkEnumerateInstanceLayerProperties,
    PFN_vkEnumeratePhysicalDevices, PFN_vkGetDeviceProcAddr, PFN_vkGetPhysicalDeviceFeatures,
    PFN_vkGetPhysicalDeviceFeatures2, PFN_vkGetPhysicalDeviceFormatProperties,
    PFN_vkGetPhysicalDeviceImageFormatProperties, PFN_vkGetPhysicalDeviceMemoryProperties,
    PFN_vkGetPhysicalDeviceMemoryProperties2, PFN_vkGetPhysicalDeviceProperties,
    PFN_vkGetPhysicalDeviceProperties2, PFN_vkGetPhysicalDeviceQueueFamilyProperties,
    PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR, PFN_vkGetPhysicalDeviceSurfaceFormatsKHR,
    PFN_vkGetPhysicalDeviceSurfacePresentModesKHR, PFN_vkGetPhysicalDeviceSurfaceSupportKHR,
    VK_API_VERSION_1_0, VK_API_VERSION_1_1, VK_API_VERSION_1_2,
    VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT, VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,
    VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT, VK_DEBUG_UTILS_MESSAGE_TYPE_PERFORMANCE_BIT_EXT,
    VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT, VK_ERROR_INCOMPATIBLE_DRIVER,
    VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT, VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT,
    VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT,
    VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT, VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT,
    VK_FORMAT_FEATURE_TRANSFER_DST_BIT, VK_FORMAT_FEATURE_TRANSFER_SRC_BIT,
    VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_PHYSICAL_DEVICE_TYPE_CPU,
    VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU, VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU,
    VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU, VK_QUEUE_COMPUTE_BIT, VK_QUEUE_GRAPHICS_BIT,
    VK_QUEUE_TRANSFER_BIT, VK_RESOLVE_MODE_AVERAGE_BIT, VK_RESOLVE_MODE_MAX_BIT,
    VK_RESOLVE_MODE_MIN_BIT, VK_RESOLVE_MODE_SAMPLE_ZERO_BIT, VK_STRUCTURE_TYPE_APPLICATION_INFO,
    VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
    VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_STENCIL_RESOLVE_PROPERTIES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, VK_SUCCESS, VkApplicationInfo,
    VkDebugUtilsMessengerCreateInfoEXT, VkDebugUtilsMessengerEXT, VkExtensionProperties,
    VkFormatProperties, VkImageFormatProperties, VkInstance, VkInstanceCreateInfo,
    VkLayerProperties, VkPhysicalDevice, VkPhysicalDeviceDepthStencilResolveProperties,
    VkPhysicalDeviceFeatures, VkPhysicalDeviceFeatures2, VkPhysicalDeviceMemoryProperties,
    VkPhysicalDevicePresentIdFeaturesKHR, VkPhysicalDevicePresentWaitFeaturesKHR,
    VkPhysicalDeviceProperties, VkPhysicalDeviceProperties2,
    VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR, VkPhysicalDeviceVulkan11Features,
    VkPhysicalDeviceVulkan12Features, VkQueueFamilyProperties, VkResult,
};

use crate::loader::VulkanLibrary;
use crate::validation::{ValidationReport, validation_callback};

const VALIDATION_LAYER_NAME: &str = "VK_LAYER_KHRONOS_validation";

pub(crate) struct InstanceInner {
    pub(crate) loader: VulkanLibrary,
    pub(crate) raw: VkInstance,
    pub(crate) api_version: u32,
    pub(crate) destroy_instance: PFN_vkDestroyInstance,
    pub(crate) create_device: PFN_vkCreateDevice,
    pub(crate) get_device_proc_addr: PFN_vkGetDeviceProcAddr,
    pub(crate) physical_devices: Vec<VkPhysicalDevice>,
    pub(crate) physical_properties: Vec<VkPhysicalDeviceProperties>,
    pub(crate) physical_features: Vec<VkPhysicalDeviceFeatures>,
    pub(crate) queue_families: Vec<Vec<VkQueueFamilyProperties>>,
    pub(crate) memory_properties: Vec<VkPhysicalDeviceMemoryProperties>,
    pub(crate) get_memory_properties2: Option<PFN_vkGetPhysicalDeviceMemoryProperties2>,
    pub(crate) shader_draw_parameters_supported: Vec<bool>,
    pub(crate) timeline_semaphore_supported: Vec<bool>,
    pub(crate) host_query_reset_supported: Vec<bool>,
    pub(crate) bindless_supported: Vec<bool>,
    pub(crate) present_id_supported: Vec<bool>,
    pub(crate) present_wait_supported: Vec<bool>,
    pub(crate) swapchain_maintenance_supported: Vec<bool>,
    pub(crate) surface_extensions_enabled: bool,
    pub(crate) surface_maintenance_khr_enabled: bool,
    pub(crate) surface_maintenance_ext_enabled: bool,
    pub(crate) destroy_surface: Option<PFN_vkDestroySurfaceKHR>,
    pub(crate) get_surface_capabilities: Option<PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR>,
    pub(crate) get_surface_formats: Option<PFN_vkGetPhysicalDeviceSurfaceFormatsKHR>,
    pub(crate) get_surface_present_modes: Option<PFN_vkGetPhysicalDeviceSurfacePresentModesKHR>,
    pub(crate) get_surface_support: Option<PFN_vkGetPhysicalDeviceSurfaceSupportKHR>,
    #[cfg(windows)]
    pub(crate) create_win32_surface: Option<PFN_vkCreateWin32SurfaceKHR>,
    #[cfg(target_os = "android")]
    pub(crate) create_android_surface: Option<PFN_vkCreateAndroidSurfaceKHR>,
    pub(crate) enumerate_device_extension_properties:
        Option<PFN_vkEnumerateDeviceExtensionProperties>,
    pub(crate) validation_enabled: bool,
    pub(crate) validation_layer_available: bool,
    pub(crate) validation_report: Option<Arc<ValidationReport>>,
    pub(crate) debug_messenger: VkDebugUtilsMessengerEXT,
    pub(crate) destroy_debug_messenger: Option<PFN_vkDestroyDebugUtilsMessengerEXT>,
}

// SAFETY: Vulkan handles are plain process-level pointers. The backend
// serializes device mutation through the core device state mutex and only
// reads immutable instance queries after construction.
unsafe impl Send for InstanceInner {}
unsafe impl Sync for InstanceInner {}

impl Drop for InstanceInner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            if !self.debug_messenger.is_null()
                && let Some(destroy) = self.destroy_debug_messenger
            {
                // SAFETY: messenger was created on this instance and is
                // destroyed before the instance.
                unsafe {
                    destroy(self.raw, self.debug_messenger, std::ptr::null());
                }
                self.debug_messenger = std::ptr::null_mut();
            }
            // SAFETY: `raw` was created by vkCreateInstance and is not used
            // after this drop.
            unsafe {
                (self.destroy_instance)(self.raw, std::ptr::null());
            }
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Public Vulkan instance wrapper returned by the backend and backend extension.
pub struct VulkanInstance {
    pub(crate) inner: Arc<InstanceInner>,
    adapters: Vec<AdapterInfo>,
}

impl std::fmt::Debug for VulkanInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VulkanInstance")
            .field("adapters", &self.adapters)
            .field("loader_version", &self.loader_version())
            .finish_non_exhaustive()
    }
}

fn vk_error(operation: &str, result: VkResult) -> RhiError {
    RhiError::BackendInitFailed(format!("{operation} failed with VkResult {result}"))
}

struct InstanceFunctions {
    destroy_instance: PFN_vkDestroyInstance,
    create_device: PFN_vkCreateDevice,
    get_device_proc_addr: PFN_vkGetDeviceProcAddr,
    get_properties: PFN_vkGetPhysicalDeviceProperties,
    get_queue_family_properties: PFN_vkGetPhysicalDeviceQueueFamilyProperties,
    get_memory_properties: PFN_vkGetPhysicalDeviceMemoryProperties,
    get_memory_properties2: Option<PFN_vkGetPhysicalDeviceMemoryProperties2>,
    get_properties2: Option<PFN_vkGetPhysicalDeviceProperties2>,
    get_format_properties: PFN_vkGetPhysicalDeviceFormatProperties,
    get_image_format_properties: PFN_vkGetPhysicalDeviceImageFormatProperties,
    get_features: Option<PFN_vkGetPhysicalDeviceFeatures>,
    get_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    enumerate_physical_devices: PFN_vkEnumeratePhysicalDevices,
    enumerate_device_extension_properties: Option<PFN_vkEnumerateDeviceExtensionProperties>,
}

struct SurfaceFunctions {
    destroy_surface: PFN_vkDestroySurfaceKHR,
    get_capabilities: PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR,
    get_formats: PFN_vkGetPhysicalDeviceSurfaceFormatsKHR,
    get_present_modes: PFN_vkGetPhysicalDeviceSurfacePresentModesKHR,
    get_support: PFN_vkGetPhysicalDeviceSurfaceSupportKHR,
    #[cfg(windows)]
    create_win32_surface: PFN_vkCreateWin32SurfaceKHR,
    #[cfg(target_os = "android")]
    create_android_surface: PFN_vkCreateAndroidSurfaceKHR,
}

impl InstanceInner {
    pub(crate) fn device_extension_supported(
        &self,
        physical_device: VkPhysicalDevice,
        name: &CStr,
    ) -> bool {
        let Some(enumerate) = self.enumerate_device_extension_properties else {
            return false;
        };
        let mut count = 0u32;
        // SAFETY: physical device belongs to this instance; null array asks
        // for the extension count.
        let result = unsafe {
            enumerate(
                physical_device,
                std::ptr::null(),
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return false;
        }
        if count == 0 {
            return false;
        }
        let mut properties = vec![VkExtensionProperties::default(); count as usize];
        // SAFETY: output slice has room for `count` entries.
        let result = unsafe {
            enumerate(
                physical_device,
                std::ptr::null(),
                &mut count,
                properties.as_mut_ptr(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return false;
        }
        properties.truncate(count as usize);
        properties.iter().any(|property| {
            // SAFETY: Vulkan returns a NUL-terminated extension name.
            let name_ptr = property.extension_name.as_ptr();
            let property_name = unsafe { CStr::from_ptr(name_ptr) };
            property_name == name
        })
    }
}

impl VulkanInstance {
    pub fn new() -> Result<Self, RhiError> {
        Self::new_with_validation(false)
    }

    pub fn new_with_validation(enable_validation: bool) -> Result<Self, RhiError> {
        let loader = VulkanLibrary::load()?;
        let loader_version = loader.loader_version();
        let requested_version = if loader_version >= VK_API_VERSION_1_2 {
            VK_API_VERSION_1_2
        } else if loader_version >= VK_API_VERSION_1_1 {
            VK_API_VERSION_1_1
        } else {
            VK_API_VERSION_1_0
        };
        let create_instance =
            unsafe { loader.global_function::<PFN_vkCreateInstance>(c"vkCreateInstance") }?;
        let app_name = CString::new("Resonate").expect("static string has no NUL");
        let engine_name = CString::new("Resonate Engine").expect("static string has no NUL");
        let surface_extensions = surface_instance_extensions(&loader);
        let has_surface_extensions = !surface_extensions.is_empty();
        let has_surface_maintenance_khr = surface_extensions
            .iter()
            .any(|name| name.as_bytes() == b"VK_KHR_surface_maintenance1");
        let has_surface_maintenance_ext = surface_extensions
            .iter()
            .any(|name| name.as_bytes() == b"VK_EXT_surface_maintenance1");
        let has_debug_utils = available_instance_extensions(&loader)
            .iter()
            .any(|extension| extension == "VK_EXT_debug_utils");
        let mut requested_extensions = surface_extensions;
        if has_debug_utils {
            requested_extensions
                .push(CString::new("VK_EXT_debug_utils").expect("static string has no NUL"));
        }
        let validation_layer_available = available_instance_layers(&loader)
            .iter()
            .any(|layer| layer == VALIDATION_LAYER_NAME);
        let requested_layers: Vec<CString> = if enable_validation && validation_layer_available {
            vec![CString::new(VALIDATION_LAYER_NAME).expect("static layer name has no NUL")]
        } else {
            Vec::new()
        };
        let mut candidates: Vec<(bool, bool)> = vec![(true, true)];
        if !requested_extensions.is_empty() {
            candidates.push((true, false));
        }
        if !requested_layers.is_empty() {
            candidates.push((false, true));
        }
        if !requested_extensions.is_empty() || !requested_layers.is_empty() {
            candidates.push((false, false));
        }
        let mut created = None;
        let mut last_error = None;
        for (use_layers, use_extensions) in candidates {
            let layers: &[CString] = if use_layers { &requested_layers } else { &[] };
            let extensions: &[CString] = if use_extensions {
                &requested_extensions
            } else {
                &[]
            };
            match create_raw_instance(
                create_instance,
                &app_name,
                &engine_name,
                requested_version,
                layers,
                extensions,
            ) {
                Ok((raw, api_version)) => {
                    let used_layers = use_layers && !requested_layers.is_empty();
                    created = Some((
                        raw,
                        api_version,
                        used_layers && validation_layer_available,
                        use_extensions && has_surface_extensions,
                        use_extensions && has_debug_utils,
                        use_extensions && has_surface_maintenance_khr,
                        use_extensions && has_surface_maintenance_ext,
                    ));
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let Some((
            raw,
            api_version,
            validation_enabled,
            surface_extensions_requested,
            debug_utils_extensions_enabled,
            surface_maintenance_khr_enabled,
            surface_maintenance_ext_enabled,
        )) = created
        else {
            return Err(last_error.unwrap_or_else(|| {
                RhiError::BackendInitFailed("failed to create Vulkan instance".to_string())
            }));
        };

        let functions = match resolve_instance_functions(&loader, raw) {
            Ok(functions) => functions,
            Err(error) => {
                // Resolve destroy directly to clean up the created instance.
                if let Ok(destroy_instance) = unsafe {
                    loader.instance_function::<PFN_vkDestroyInstance>(raw, c"vkDestroyInstance")
                } {
                    // SAFETY: `raw` was just created and is not published.
                    unsafe { destroy_instance(raw, std::ptr::null()) };
                }
                return Err(error);
            }
        };

        let mut debug_messenger: VkDebugUtilsMessengerEXT = std::ptr::null_mut();
        let mut destroy_debug_messenger: Option<PFN_vkDestroyDebugUtilsMessengerEXT> = None;
        let mut validation_report: Option<Arc<ValidationReport>> = None;
        if validation_enabled && debug_utils_extensions_enabled {
            let create_messenger = unsafe {
                loader.instance_function::<PFN_vkCreateDebugUtilsMessengerEXT>(
                    raw,
                    c"vkCreateDebugUtilsMessengerEXT",
                )
            };
            let destroy_messenger = unsafe {
                loader.instance_function::<PFN_vkDestroyDebugUtilsMessengerEXT>(
                    raw,
                    c"vkDestroyDebugUtilsMessengerEXT",
                )
            };
            match (create_messenger, destroy_messenger) {
                (Ok(create), Ok(destroy)) => {
                    let report = Arc::new(ValidationReport::default());
                    let create_info = VkDebugUtilsMessengerCreateInfoEXT {
                        s_type: VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
                        p_next: std::ptr::null(),
                        flags: 0,
                        message_severity: VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT
                            | VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT,
                        message_type: VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT
                            | VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT
                            | VK_DEBUG_UTILS_MESSAGE_TYPE_PERFORMANCE_BIT_EXT,
                        pfn_user_callback: Some(validation_callback),
                        p_user_data: Arc::as_ptr(&report) as *mut c_void,
                    };
                    let mut messenger: VkDebugUtilsMessengerEXT = std::ptr::null_mut();
                    // SAFETY: create info references live locals and instance
                    // is valid; output handle pointer is valid.
                    let result =
                        unsafe { create(raw, &create_info, std::ptr::null(), &mut messenger) };
                    if result != VK_SUCCESS {
                        // SAFETY: instance is live and not published yet.
                        unsafe { (functions.destroy_instance)(raw, std::ptr::null()) };
                        return Err(vk_error("vkCreateDebugUtilsMessengerEXT", result));
                    }
                    debug_messenger = messenger;
                    destroy_debug_messenger = Some(destroy);
                    validation_report = Some(report);
                }
                _ => {
                    // SAFETY: instance is live and not published yet.
                    unsafe { (functions.destroy_instance)(raw, std::ptr::null()) };
                    return Err(RhiError::BackendInitFailed(
                        "VK_EXT_debug_utils entry points are unavailable".to_string(),
                    ));
                }
            }
        }

        let surface_functions = if surface_extensions_requested {
            resolve_surface_functions(&loader, raw)
        } else {
            None
        };
        let surface_extensions_enabled = surface_functions.is_some();

        let setup = (|| -> Result<_, RhiError> {
            let physical_devices =
                enumerate_physical_devices(raw, functions.enumerate_physical_devices)?;
            let mut physical_properties = Vec::with_capacity(physical_devices.len());
            let mut physical_features = Vec::with_capacity(physical_devices.len());
            let mut queue_families = Vec::with_capacity(physical_devices.len());
            let mut memory_properties = Vec::with_capacity(physical_devices.len());
            let mut shader_draw_parameters_supported = Vec::with_capacity(physical_devices.len());
            let mut timeline_semaphore_supported = Vec::with_capacity(physical_devices.len());
            let mut host_query_reset_supported = Vec::with_capacity(physical_devices.len());
            let mut bindless_supported = Vec::with_capacity(physical_devices.len());
            let mut present_id_supported = Vec::with_capacity(physical_devices.len());
            let mut present_wait_supported = Vec::with_capacity(physical_devices.len());
            let mut swapchain_maintenance_supported = Vec::with_capacity(physical_devices.len());
            let mut adapters = Vec::with_capacity(physical_devices.len());
            for &physical_device in &physical_devices {
                let mut properties = VkPhysicalDeviceProperties::default();
                // SAFETY: physical device belongs to the live instance.
                unsafe { (functions.get_properties)(physical_device, &mut properties) };
                let families =
                    query_queue_families(functions.get_queue_family_properties, physical_device);
                let mut memory = VkPhysicalDeviceMemoryProperties::default();
                // SAFETY: physical device belongs to the live instance.
                unsafe { (functions.get_memory_properties)(physical_device, &mut memory) };
                let shader_draw_parameters = query_vulkan11_features(
                    api_version,
                    properties.api_version,
                    functions.get_features2,
                    physical_device,
                );
                let (timeline_supported, host_query_reset, bindless) = query_vulkan12_features(
                    api_version,
                    properties.api_version,
                    functions.get_features2,
                    physical_device,
                );
                let features = query_core_features(
                    functions.get_features2,
                    functions.get_features,
                    physical_device,
                );
                let format_features = query_format_features(
                    functions.get_format_properties,
                    functions.get_image_format_properties,
                    physical_device,
                );
                let resolve_caps = query_depth_stencil_resolve_caps(
                    api_version,
                    properties.api_version,
                    functions.get_properties2,
                    physical_device,
                );
                let (present_id, present_wait, swapchain_maintenance) = query_presentation_features(
                    functions.get_features2,
                    functions.enumerate_device_extension_properties,
                    physical_device,
                    surface_maintenance_khr_enabled,
                    surface_maintenance_ext_enabled,
                );
                adapters.push(adapter_info(
                    &properties,
                    &families,
                    timeline_supported,
                    &features,
                    &memory,
                    format_features,
                    resolve_caps,
                    present_id,
                    present_wait,
                    swapchain_maintenance,
                    bindless,
                ));
                physical_properties.push(properties);
                physical_features.push(features);
                queue_families.push(families);
                memory_properties.push(memory);
                shader_draw_parameters_supported.push(shader_draw_parameters);
                timeline_semaphore_supported.push(timeline_supported);
                host_query_reset_supported.push(host_query_reset);
                bindless_supported.push(bindless);
                present_id_supported.push(present_id);
                present_wait_supported.push(present_wait);
                swapchain_maintenance_supported.push(swapchain_maintenance);
            }
            Ok((
                physical_devices,
                physical_properties,
                physical_features,
                queue_families,
                memory_properties,
                shader_draw_parameters_supported,
                timeline_semaphore_supported,
                host_query_reset_supported,
                bindless_supported,
                present_id_supported,
                present_wait_supported,
                swapchain_maintenance_supported,
                adapters,
            ))
        })();

        let (
            physical_devices,
            physical_properties,
            physical_features,
            queue_families,
            memory_properties,
            shader_draw_parameters_supported,
            timeline_semaphore_supported,
            host_query_reset_supported,
            bindless_supported,
            present_id_supported,
            present_wait_supported,
            swapchain_maintenance_supported,
            adapters,
        ) = match setup {
            Ok(values) => values,
            Err(error) => {
                if !debug_messenger.is_null()
                    && let Some(destroy) = destroy_debug_messenger
                {
                    // SAFETY: messenger was created on this instance.
                    unsafe { destroy(raw, debug_messenger, std::ptr::null()) };
                }
                // SAFETY: instance setup failed before publication.
                unsafe { (functions.destroy_instance)(raw, std::ptr::null()) };
                return Err(error);
            }
        };

        let inner = Arc::new(InstanceInner {
            loader,
            raw,
            api_version,
            destroy_instance: functions.destroy_instance,
            create_device: functions.create_device,
            get_device_proc_addr: functions.get_device_proc_addr,
            physical_devices,
            physical_properties,
            physical_features,
            queue_families,
            memory_properties,
            get_memory_properties2: functions.get_memory_properties2,
            shader_draw_parameters_supported,
            timeline_semaphore_supported,
            host_query_reset_supported,
            bindless_supported,
            present_id_supported,
            present_wait_supported,
            swapchain_maintenance_supported,
            surface_extensions_enabled,
            surface_maintenance_khr_enabled,
            surface_maintenance_ext_enabled,
            destroy_surface: surface_functions.as_ref().map(|f| f.destroy_surface),
            get_surface_capabilities: surface_functions.as_ref().map(|f| f.get_capabilities),
            get_surface_formats: surface_functions.as_ref().map(|f| f.get_formats),
            get_surface_present_modes: surface_functions.as_ref().map(|f| f.get_present_modes),
            get_surface_support: surface_functions.as_ref().map(|f| f.get_support),
            #[cfg(windows)]
            create_win32_surface: surface_functions.as_ref().map(|f| f.create_win32_surface),
            #[cfg(target_os = "android")]
            create_android_surface: surface_functions.as_ref().map(|f| f.create_android_surface),
            enumerate_device_extension_properties: functions.enumerate_device_extension_properties,
            validation_enabled,
            validation_layer_available,
            validation_report,
            debug_messenger,
            destroy_debug_messenger,
        });
        Ok(Self { inner, adapters })
    }

    pub fn raw_instance(&self) -> *mut c_void {
        self.inner.raw
    }

    pub fn loader_version(&self) -> u32 {
        self.inner.loader.loader_version()
    }

    pub fn physical_device(&self, adapter_index: usize) -> Option<*mut c_void> {
        self.inner
            .physical_devices
            .get(adapter_index)
            .map(|device| device.cast())
    }

    pub fn adapter_api_version(&self, adapter_index: usize) -> Option<u32> {
        self.inner
            .physical_properties
            .get(adapter_index)
            .map(|properties| properties.api_version)
    }

    pub fn adapter_driver_version(&self, adapter_index: usize) -> Option<u32> {
        self.inner
            .physical_properties
            .get(adapter_index)
            .map(|properties| properties.driver_version)
    }

    /// Whether the instance enabled surface extensions and loaded the
    /// platform surface creation entry points.
    pub fn surface_supported(&self) -> bool {
        self.inner.surface_extensions_enabled
    }

    /// Whether the requested Vulkan validation layer was actually enabled.
    pub fn validation_enabled(&self) -> bool {
        self.inner.validation_enabled
    }

    /// Whether `VK_LAYER_KHRONOS_validation` is installed on this machine.
    pub fn validation_layer_available(&self) -> bool {
        self.inner.validation_layer_available
    }

    /// Validation diagnostics collected through the debug utils messenger.
    pub fn validation_report(&self) -> Option<&ValidationReport> {
        self.inner.validation_report.as_deref()
    }
}

fn resolve_instance_functions(
    loader: &VulkanLibrary,
    raw: VkInstance,
) -> Result<InstanceFunctions, RhiError> {
    // SAFETY: `raw` is a live VkInstance and each symbol name matches the
    // exact Vulkan function pointer type.
    unsafe {
        Ok(InstanceFunctions {
            destroy_instance: loader
                .instance_function::<PFN_vkDestroyInstance>(raw, c"vkDestroyInstance")?,
            create_device: loader
                .instance_function::<PFN_vkCreateDevice>(raw, c"vkCreateDevice")?,
            get_device_proc_addr: loader
                .instance_function::<PFN_vkGetDeviceProcAddr>(raw, c"vkGetDeviceProcAddr")?,
            get_properties: loader.instance_function::<PFN_vkGetPhysicalDeviceProperties>(
                raw,
                c"vkGetPhysicalDeviceProperties",
            )?,
            get_queue_family_properties: loader
                .instance_function::<PFN_vkGetPhysicalDeviceQueueFamilyProperties>(
                    raw,
                    c"vkGetPhysicalDeviceQueueFamilyProperties",
                )?,
            get_memory_properties: loader
                .instance_function::<PFN_vkGetPhysicalDeviceMemoryProperties>(
                    raw,
                    c"vkGetPhysicalDeviceMemoryProperties",
                )?,
            get_memory_properties2: loader
                .instance_function::<PFN_vkGetPhysicalDeviceMemoryProperties2>(
                    raw,
                    c"vkGetPhysicalDeviceMemoryProperties2",
                )
                .ok(),
            get_properties2: loader
                .instance_function::<PFN_vkGetPhysicalDeviceProperties2>(
                    raw,
                    c"vkGetPhysicalDeviceProperties2",
                )
                .ok(),
            get_format_properties: loader
                .instance_function::<PFN_vkGetPhysicalDeviceFormatProperties>(
                    raw,
                    c"vkGetPhysicalDeviceFormatProperties",
                )?,
            get_image_format_properties: loader
                .instance_function::<PFN_vkGetPhysicalDeviceImageFormatProperties>(
                    raw,
                    c"vkGetPhysicalDeviceImageFormatProperties",
                )?,
            get_features: loader
                .instance_function::<PFN_vkGetPhysicalDeviceFeatures>(
                    raw,
                    c"vkGetPhysicalDeviceFeatures",
                )
                .ok(),
            get_features2: loader
                .instance_function::<PFN_vkGetPhysicalDeviceFeatures2>(
                    raw,
                    c"vkGetPhysicalDeviceFeatures2",
                )
                .ok(),
            enumerate_physical_devices: loader
                .instance_function::<PFN_vkEnumeratePhysicalDevices>(
                    raw,
                    c"vkEnumeratePhysicalDevices",
                )?,
            enumerate_device_extension_properties: loader
                .instance_function::<PFN_vkEnumerateDeviceExtensionProperties>(
                    raw,
                    c"vkEnumerateDeviceExtensionProperties",
                )
                .ok(),
        })
    }
}

fn resolve_surface_functions(loader: &VulkanLibrary, raw: VkInstance) -> Option<SurfaceFunctions> {
    // SAFETY: `raw` is a live VkInstance and each symbol name matches the
    // exact Vulkan function pointer type.
    unsafe {
        let destroy_surface = loader
            .instance_function::<PFN_vkDestroySurfaceKHR>(raw, c"vkDestroySurfaceKHR")
            .ok()?;
        let get_capabilities = loader
            .instance_function::<PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR>(
                raw,
                c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR",
            )
            .ok()?;
        let get_formats = loader
            .instance_function::<PFN_vkGetPhysicalDeviceSurfaceFormatsKHR>(
                raw,
                c"vkGetPhysicalDeviceSurfaceFormatsKHR",
            )
            .ok()?;
        let get_present_modes = loader
            .instance_function::<PFN_vkGetPhysicalDeviceSurfacePresentModesKHR>(
                raw,
                c"vkGetPhysicalDeviceSurfacePresentModesKHR",
            )
            .ok()?;
        let get_support = loader
            .instance_function::<PFN_vkGetPhysicalDeviceSurfaceSupportKHR>(
                raw,
                c"vkGetPhysicalDeviceSurfaceSupportKHR",
            )
            .ok()?;
        #[cfg(windows)]
        let create_win32_surface = loader
            .instance_function::<PFN_vkCreateWin32SurfaceKHR>(raw, c"vkCreateWin32SurfaceKHR")
            .ok()?;
        #[cfg(target_os = "android")]
        let create_android_surface = loader
            .instance_function::<PFN_vkCreateAndroidSurfaceKHR>(raw, c"vkCreateAndroidSurfaceKHR")
            .ok()?;
        Some(SurfaceFunctions {
            destroy_surface,
            get_capabilities,
            get_formats,
            get_present_modes,
            get_support,
            #[cfg(windows)]
            create_win32_surface,
            #[cfg(target_os = "android")]
            create_android_surface,
        })
    }
}

fn available_instance_extensions(loader: &VulkanLibrary) -> Vec<String> {
    let Ok(enumerate) = (unsafe {
        loader.global_function::<PFN_vkEnumerateInstanceExtensionProperties>(
            c"vkEnumerateInstanceExtensionProperties",
        )
    }) else {
        return Vec::new();
    };
    let mut count = 0u32;
    // SAFETY: null layer name queries global extensions and null array asks
    // for the count.
    let result = unsafe { enumerate(std::ptr::null(), &mut count, std::ptr::null_mut()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Vec::new();
    }
    if count == 0 {
        return Vec::new();
    }
    let mut properties = vec![VkExtensionProperties::default(); count as usize];
    // SAFETY: output slice has room for `count` entries.
    let result = unsafe { enumerate(std::ptr::null(), &mut count, properties.as_mut_ptr()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Vec::new();
    }
    properties.truncate(count as usize);
    properties
        .into_iter()
        .filter_map(|property| {
            // SAFETY: Vulkan returns a NUL-terminated extension name.
            let name_ptr = property.extension_name.as_ptr();
            let name = unsafe { CStr::from_ptr(name_ptr) };
            Some(name.to_str().ok()?.to_string())
        })
        .collect()
}

fn available_instance_layers(loader: &VulkanLibrary) -> Vec<String> {
    let Ok(enumerate) = (unsafe {
        loader.global_function::<PFN_vkEnumerateInstanceLayerProperties>(
            c"vkEnumerateInstanceLayerProperties",
        )
    }) else {
        return Vec::new();
    };
    let mut count = 0u32;
    // SAFETY: null array asks for the layer count.
    let result = unsafe { enumerate(&mut count, std::ptr::null_mut()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Vec::new();
    }
    if count == 0 {
        return Vec::new();
    }
    let mut properties = vec![VkLayerProperties::default(); count as usize];
    // SAFETY: output slice has room for `count` entries.
    let result = unsafe { enumerate(&mut count, properties.as_mut_ptr()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Vec::new();
    }
    properties.truncate(count as usize);
    properties
        .into_iter()
        .filter_map(|property| {
            // SAFETY: Vulkan returns a NUL-terminated layer name.
            let name = unsafe { CStr::from_ptr(property.layer_name.as_ptr()) };
            Some(name.to_str().ok()?.to_string())
        })
        .collect()
}

fn surface_instance_extensions(loader: &VulkanLibrary) -> Vec<CString> {
    #[cfg(windows)]
    let required = ["VK_KHR_surface", "VK_KHR_win32_surface"];
    #[cfg(target_os = "android")]
    let required = ["VK_KHR_surface", "VK_KHR_android_surface"];
    #[cfg(not(any(windows, target_os = "android")))]
    let required: [&str; 0] = [];

    if required.is_empty() {
        return Vec::new();
    }
    let available = available_instance_extensions(loader);
    if !required
        .iter()
        .all(|name| available.iter().any(|available| available == name))
    {
        return Vec::new();
    }
    let mut extensions: Vec<String> = required.into_iter().map(str::to_string).collect();
    let has_capabilities2 = available
        .iter()
        .any(|name| name == "VK_KHR_get_surface_capabilities2");
    if has_capabilities2 {
        extensions.push("VK_KHR_get_surface_capabilities2".to_string());
        if available
            .iter()
            .any(|name| name == "VK_KHR_surface_maintenance1")
        {
            extensions.push("VK_KHR_surface_maintenance1".to_string());
        } else if available
            .iter()
            .any(|name| name == "VK_EXT_surface_maintenance1")
        {
            extensions.push("VK_EXT_surface_maintenance1".to_string());
        }
    }
    extensions
        .into_iter()
        .filter_map(|name| CString::new(name).ok())
        .collect()
}

fn enumerate_physical_devices(
    instance: VkInstance,
    function: PFN_vkEnumeratePhysicalDevices,
) -> Result<Vec<VkPhysicalDevice>, RhiError> {
    let mut count = 0u32;
    // SAFETY: instance is valid; null array asks for the device count.
    let result = unsafe { function(instance, &mut count, std::ptr::null_mut()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Err(vk_error("vkEnumeratePhysicalDevices", result));
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut devices = vec![std::ptr::null_mut(); count as usize];
    // SAFETY: output slice has room for `count` handles.
    let result = unsafe { function(instance, &mut count, devices.as_mut_ptr()) };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return Err(vk_error("vkEnumeratePhysicalDevices", result));
    }
    devices.truncate(count as usize);
    Ok(devices)
}

fn query_core_features(
    get_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    get_features: Option<PFN_vkGetPhysicalDeviceFeatures>,
    physical_device: VkPhysicalDevice,
) -> VkPhysicalDeviceFeatures {
    if let Some(get_features2) = get_features2 {
        let mut features2 = VkPhysicalDeviceFeatures2 {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
            p_next: std::ptr::null_mut(),
            features: VkPhysicalDeviceFeatures::default(),
        };
        // SAFETY: physical device is valid and features2 uses the matching sType.
        unsafe { get_features2(physical_device, &mut features2) };
        return features2.features;
    }
    if let Some(get_features) = get_features {
        let mut features = VkPhysicalDeviceFeatures::default();
        // SAFETY: physical device is valid and the output pointer is valid.
        unsafe { get_features(physical_device, &mut features) };
        return features;
    }
    VkPhysicalDeviceFeatures::default()
}

fn query_vulkan11_features(
    instance_api_version: u32,
    device_api_version: u32,
    get_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    physical_device: VkPhysicalDevice,
) -> bool {
    if instance_api_version < VK_API_VERSION_1_1 || device_api_version < VK_API_VERSION_1_1 {
        return false;
    }
    let Some(get_features2) = get_features2 else {
        return false;
    };
    let mut features11 = VkPhysicalDeviceVulkan11Features {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
        ..Default::default()
    };
    let mut features2 = VkPhysicalDeviceFeatures2 {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        p_next: (&mut features11 as *mut VkPhysicalDeviceVulkan11Features).cast(),
        features: VkPhysicalDeviceFeatures::default(),
    };
    // SAFETY: physical device is valid and the feature chain uses Vulkan 1.1
    // structures with the matching sType.
    unsafe { get_features2(physical_device, &mut features2) };
    features11.shader_draw_parameters != 0
}

fn query_vulkan12_features(
    instance_api_version: u32,
    device_api_version: u32,
    get_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    physical_device: VkPhysicalDevice,
) -> (bool, bool, bool) {
    if instance_api_version < VK_API_VERSION_1_2 || device_api_version < VK_API_VERSION_1_2 {
        return (false, false, false);
    }
    let Some(get_features2) = get_features2 else {
        return (false, false, false);
    };
    let mut features12 = VkPhysicalDeviceVulkan12Features {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
        ..Default::default()
    };
    let mut features2 = VkPhysicalDeviceFeatures2 {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        p_next: (&mut features12 as *mut VkPhysicalDeviceVulkan12Features).cast(),
        features: VkPhysicalDeviceFeatures::default(),
    };
    // SAFETY: physical device is valid and the feature chain uses Vulkan 1.2
    // structures with the matching sType.
    unsafe { get_features2(physical_device, &mut features2) };
    let bindless = features12.descriptor_indexing != 0
        && features12.shader_uniform_buffer_array_non_uniform_indexing != 0
        && features12.shader_sampled_image_array_non_uniform_indexing != 0
        && features12.shader_storage_buffer_array_non_uniform_indexing != 0
        && features12.shader_storage_image_array_non_uniform_indexing != 0
        && features12.descriptor_binding_partially_bound != 0
        && features12.runtime_descriptor_array != 0;
    (
        features12.timeline_semaphore != 0,
        features12.host_query_reset != 0,
        bindless,
    )
}

fn resolve_mode_set(flags: u32) -> DepthStencilResolveModeSet {
    let mut set = DepthStencilResolveModeSet::NONE;
    if flags & VK_RESOLVE_MODE_SAMPLE_ZERO_BIT != 0 {
        set = set | DepthStencilResolveModeSet::SAMPLE_ZERO;
    }
    if flags & VK_RESOLVE_MODE_AVERAGE_BIT != 0 {
        set = set | DepthStencilResolveModeSet::AVERAGE;
    }
    if flags & VK_RESOLVE_MODE_MIN_BIT != 0 {
        set = set | DepthStencilResolveModeSet::MIN;
    }
    if flags & VK_RESOLVE_MODE_MAX_BIT != 0 {
        set = set | DepthStencilResolveModeSet::MAX;
    }
    set
}

fn query_depth_stencil_resolve_caps(
    instance_api_version: u32,
    device_api_version: u32,
    get_properties2: Option<PFN_vkGetPhysicalDeviceProperties2>,
    physical_device: VkPhysicalDevice,
) -> DepthStencilResolveCaps {
    if instance_api_version < VK_API_VERSION_1_2 || device_api_version < VK_API_VERSION_1_2 {
        return DepthStencilResolveCaps::NONE;
    }
    let Some(get_properties2) = get_properties2 else {
        return DepthStencilResolveCaps::NONE;
    };
    let mut properties = VkPhysicalDeviceDepthStencilResolveProperties {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_STENCIL_RESOLVE_PROPERTIES,
        ..Default::default()
    };
    let mut properties2 = VkPhysicalDeviceProperties2 {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
        p_next: (&mut properties as *mut VkPhysicalDeviceDepthStencilResolveProperties).cast(),
        properties: VkPhysicalDeviceProperties::default(),
    };
    // SAFETY: physical device is valid and the property chain uses matching sType values.
    unsafe { get_properties2(physical_device, &mut properties2) };
    DepthStencilResolveCaps {
        depth_modes: resolve_mode_set(properties.supported_depth_resolve_modes),
        stencil_modes: resolve_mode_set(properties.supported_stencil_resolve_modes),
        independent_resolve_none: properties.independent_resolve_none != 0,
        independent_resolve: properties.independent_resolve != 0,
    }
}

fn raw_device_extension_supported(
    enumerate: Option<PFN_vkEnumerateDeviceExtensionProperties>,
    physical_device: VkPhysicalDevice,
    name: &CStr,
) -> bool {
    let Some(enumerate) = enumerate else {
        return false;
    };
    let mut count = 0u32;
    // SAFETY: physical device is valid; null array requests the count.
    let result = unsafe {
        enumerate(
            physical_device,
            std::ptr::null(),
            &mut count,
            std::ptr::null_mut(),
        )
    };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return false;
    }
    if count == 0 {
        return false;
    }
    let mut properties = vec![VkExtensionProperties::default(); count as usize];
    // SAFETY: output slice has room for `count` entries.
    let result = unsafe {
        enumerate(
            physical_device,
            std::ptr::null(),
            &mut count,
            properties.as_mut_ptr(),
        )
    };
    if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
        return false;
    }
    properties.truncate(count as usize);
    properties.iter().any(|property| {
        // SAFETY: Vulkan returns a NUL-terminated extension name.
        let name_ptr = property.extension_name.as_ptr();
        let property_name = unsafe { CStr::from_ptr(name_ptr) };
        property_name == name
    })
}

fn query_presentation_features(
    get_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    enumerate: Option<PFN_vkEnumerateDeviceExtensionProperties>,
    physical_device: VkPhysicalDevice,
    surface_maintenance_khr: bool,
    surface_maintenance_ext: bool,
) -> (bool, bool, bool) {
    let present_id_ext =
        raw_device_extension_supported(enumerate, physical_device, c"VK_KHR_present_id");
    let present_wait_ext =
        raw_device_extension_supported(enumerate, physical_device, c"VK_KHR_present_wait");
    let maintenance_ext = (surface_maintenance_khr
        && raw_device_extension_supported(
            enumerate,
            physical_device,
            c"VK_KHR_swapchain_maintenance1",
        ))
        || (surface_maintenance_ext
            && raw_device_extension_supported(
                enumerate,
                physical_device,
                c"VK_EXT_swapchain_maintenance1",
            ));
    let Some(get_features2) = get_features2 else {
        return (false, false, false);
    };
    let mut present_id = VkPhysicalDevicePresentIdFeaturesKHR {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR,
        ..Default::default()
    };
    let mut present_wait = VkPhysicalDevicePresentWaitFeaturesKHR {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR,
        ..Default::default()
    };
    let mut maintenance = VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_KHR,
        ..Default::default()
    };
    maintenance.p_next = (&mut present_wait as *mut VkPhysicalDevicePresentWaitFeaturesKHR).cast();
    present_wait.p_next = (&mut present_id as *mut VkPhysicalDevicePresentIdFeaturesKHR).cast();
    let mut features2 = VkPhysicalDeviceFeatures2 {
        s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        p_next: (&mut maintenance as *mut VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR).cast(),
        features: VkPhysicalDeviceFeatures::default(),
    };
    // SAFETY: physical device is valid and every chained structure uses its
    // matching sType and remains live for the duration of the call.
    unsafe { get_features2(physical_device, &mut features2) };
    (
        present_id_ext && present_id.present_id != 0,
        present_id_ext && present_wait_ext && present_wait.present_wait != 0,
        maintenance_ext && maintenance.swapchain_maintenance_1 != 0,
    )
}

fn create_raw_instance(
    create_instance: PFN_vkCreateInstance,
    app_name: &CString,
    engine_name: &CString,
    api_version: u32,
    layers: &[CString],
    extensions: &[CString],
) -> Result<(VkInstance, u32), RhiError> {
    let app_info = VkApplicationInfo {
        s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
        p_next: std::ptr::null(),
        p_application_name: app_name.as_ptr(),
        application_version: 1,
        p_engine_name: engine_name.as_ptr(),
        engine_version: 1,
        api_version,
    };
    let layer_names: Vec<*const c_char> = layers.iter().map(|name| name.as_ptr()).collect();
    let extension_names: Vec<*const c_char> = extensions.iter().map(|name| name.as_ptr()).collect();
    let create_info = VkInstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_next: std::ptr::null(),
        flags: 0,
        p_application_info: &app_info,
        enabled_layer_count: layer_names.len() as u32,
        pp_enabled_layer_names: if layer_names.is_empty() {
            std::ptr::null()
        } else {
            layer_names.as_ptr()
        },
        enabled_extension_count: extension_names.len() as u32,
        pp_enabled_extension_names: if extension_names.is_empty() {
            std::ptr::null()
        } else {
            extension_names.as_ptr()
        },
    };
    let mut instance: VkInstance = std::ptr::null_mut();
    // SAFETY: create info pointers reference live locals for the duration of
    // the call and the output pointer is valid.
    let result = unsafe { create_instance(&create_info, std::ptr::null(), &mut instance) };
    if result == VK_SUCCESS {
        return Ok((instance, api_version));
    }
    if result == VK_ERROR_INCOMPATIBLE_DRIVER && api_version != VK_API_VERSION_1_0 {
        let app_info_1_0 = VkApplicationInfo {
            api_version: VK_API_VERSION_1_0,
            ..app_info
        };
        let create_info_1_0 = VkInstanceCreateInfo {
            p_application_info: &app_info_1_0,
            ..create_info
        };
        let mut fallback: VkInstance = std::ptr::null_mut();
        // SAFETY: same preconditions as above.
        let result = unsafe { create_instance(&create_info_1_0, std::ptr::null(), &mut fallback) };
        if result == VK_SUCCESS {
            return Ok((fallback, VK_API_VERSION_1_0));
        }
        return Err(vk_error("vkCreateInstance", result));
    }
    Err(vk_error("vkCreateInstance", result))
}

fn query_queue_families(
    function: PFN_vkGetPhysicalDeviceQueueFamilyProperties,
    physical_device: VkPhysicalDevice,
) -> Vec<VkQueueFamilyProperties> {
    let mut count = 0u32;
    // SAFETY: physical device is valid and null pointer requests the count.
    unsafe { function(physical_device, &mut count, std::ptr::null_mut()) };
    if count == 0 {
        return Vec::new();
    }
    let mut families = vec![VkQueueFamilyProperties::default(); count as usize];
    // SAFETY: output slice has `count` elements.
    unsafe { function(physical_device, &mut count, families.as_mut_ptr()) };
    families.truncate(count as usize);
    families
}

pub(crate) fn select_queue_family(
    families: &[VkQueueFamilyProperties],
) -> Option<(usize, &VkQueueFamilyProperties)> {
    let mut best: Option<(usize, &VkQueueFamilyProperties)> = None;
    let mut best_score = 0u8;
    for (index, family) in families.iter().enumerate() {
        if family.queue_count == 0 {
            continue;
        }
        let mut score = 0u8;
        if family.queue_flags & VK_QUEUE_GRAPHICS_BIT != 0 {
            score += 4;
        }
        if family.queue_flags & VK_QUEUE_COMPUTE_BIT != 0 {
            score += 2;
        }
        if family.queue_flags & VK_QUEUE_TRANSFER_BIT != 0 {
            score += 1;
        }
        if score > best_score {
            best_score = score;
            best = Some((index, family));
        }
    }
    best
}

fn queue_support_for_flags(flags: u32) -> QueueSupport {
    let graphics = flags & VK_QUEUE_GRAPHICS_BIT != 0;
    let compute = graphics || flags & VK_QUEUE_COMPUTE_BIT != 0;
    let transfer = compute || flags & VK_QUEUE_TRANSFER_BIT != 0;
    QueueSupport {
        graphics,
        compute,
        transfer,
        async_compute: false,
    }
}

fn memory_type_supports(memory: &VkPhysicalDeviceMemoryProperties, property: u32) -> bool {
    let count = memory
        .memory_type_count
        .min(memory.memory_types.len() as u32);
    (0..count).any(|index| memory.memory_types[index as usize].property_flags & property != 0)
}

fn query_format_features(
    get_format_properties: PFN_vkGetPhysicalDeviceFormatProperties,
    get_image_format_properties: PFN_vkGetPhysicalDeviceImageFormatProperties,
    physical_device: VkPhysicalDevice,
) -> FormatFeatureSet {
    let mut set = FormatFeatureSet::empty();
    for format in TextureFormat::ALL {
        let Ok(vk_format) = crate::convert::vk_format(format) else {
            continue;
        };
        let mut properties = VkFormatProperties::default();
        // SAFETY: physical device is valid and format is a core Vulkan format.
        unsafe { get_format_properties(physical_device, vk_format, &mut properties) };
        let optimal = properties.optimal_tiling_features;
        let attachment_usage = if format.is_depth_stencil() {
            VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
        } else {
            VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
        };
        let mut image_properties = VkImageFormatProperties::default();
        // SAFETY: physical device is valid and all arguments are valid Vulkan
        // image creation parameters for this format.
        let result = unsafe {
            get_image_format_properties(
                physical_device,
                vk_format,
                VK_IMAGE_TYPE_2D,
                VK_IMAGE_TILING_OPTIMAL,
                attachment_usage,
                0,
                &mut image_properties,
            )
        };
        let mut sample_counts = SampleCounts::NONE;
        if result == VK_SUCCESS {
            if image_properties.sample_counts & 1 != 0 {
                sample_counts = sample_counts | SampleCounts::ONE;
            }
            if image_properties.sample_counts & 2 != 0 {
                sample_counts = sample_counts | SampleCounts::TWO;
            }
            if image_properties.sample_counts & 4 != 0 {
                sample_counts = sample_counts | SampleCounts::FOUR;
            }
            if image_properties.sample_counts & 8 != 0 {
                sample_counts = sample_counts | SampleCounts::EIGHT;
            }
        }
        let color_attachment = optimal & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT != 0;
        let depth_stencil_attachment =
            optimal & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT != 0;
        set.set(
            format,
            FormatFeatures {
                sample_counts,
                sampled: optimal & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT != 0,
                storage: optimal & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT != 0,
                color_attachment,
                depth_stencil_attachment,
                input_attachment: color_attachment || depth_stencil_attachment,
                blended_color_attachment: optimal & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT
                    != 0,
                linear_filter: optimal & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0,
                transfer_src: optimal & VK_FORMAT_FEATURE_TRANSFER_SRC_BIT != 0,
                transfer_dst: optimal & VK_FORMAT_FEATURE_TRANSFER_DST_BIT != 0,
            },
        );
    }
    set
}

#[allow(clippy::too_many_arguments)]
fn adapter_info(
    properties: &VkPhysicalDeviceProperties,
    families: &[VkQueueFamilyProperties],
    timeline_semaphore_supported: bool,
    features: &VkPhysicalDeviceFeatures,
    memory: &VkPhysicalDeviceMemoryProperties,
    format_features: FormatFeatureSet,
    depth_stencil_resolve: DepthStencilResolveCaps,
    present_id: bool,
    present_wait: bool,
    swapchain_maintenance: bool,
    bindless: bool,
) -> AdapterInfo {
    let support = select_queue_family(families)
        .map(|(_, family)| queue_support_for_flags(family.queue_flags))
        .unwrap_or(QueueSupport {
            graphics: false,
            compute: false,
            transfer: false,
            async_compute: false,
        });
    let mut caps = DeviceCaps::null();
    caps.queue_support = support;
    caps.features.timeline_semaphores = timeline_semaphore_supported;
    caps.features.memoryless_attachments =
        memory_type_supports(memory, crate::ffi::VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT);
    caps.features.render_pass_subpasses = true;
    caps.features.bindless = bindless;
    caps.bindless = if bindless {
        let limits = &properties.limits;
        let sampled_images = limits
            .maxPerStageDescriptorSampledImages
            .min(limits.maxDescriptorSetSampledImages);
        BindlessCaps {
            max_sampled_images: sampled_images,
            max_samplers: limits
                .maxPerStageDescriptorSamplers
                .min(limits.maxDescriptorSetSamplers),
            max_storage_images: limits
                .maxPerStageDescriptorStorageImages
                .min(limits.maxDescriptorSetStorageImages),
            max_storage_buffers: limits
                .maxPerStageDescriptorStorageBuffers
                .min(limits.maxDescriptorSetStorageBuffers),
            max_uniform_buffers: limits
                .maxPerStageDescriptorUniformBuffers
                .min(limits.maxDescriptorSetUniformBuffers),
            max_combined_image_samplers: sampled_images,
            max_input_attachments: limits
                .maxPerStageDescriptorInputAttachments
                .min(limits.maxDescriptorSetInputAttachments),
        }
    } else {
        BindlessCaps::NONE
    };
    caps.features.sampler_anisotropy = features.raw[CORE_FEATURE_SAMPLER_ANISOTROPY] != 0;
    caps.features.texture_compression_bc = features.raw[CORE_FEATURE_TEXTURE_COMPRESSION_BC] != 0;
    caps.features.pipeline_statistics_queries =
        features.raw[CORE_FEATURE_PIPELINE_STATISTICS_QUERY] != 0;
    caps.features.depth_stencil_resolve = depth_stencil_resolve.depth_modes.bits() != 0
        || depth_stencil_resolve.stencil_modes.bits() != 0;
    caps.depth_stencil_resolve = depth_stencil_resolve;
    caps.presentation.present_id = present_id;
    caps.presentation.present_wait = present_wait;
    caps.presentation.present_fence = swapchain_maintenance;
    caps.format_features = format_features;
    let limits = &properties.limits;
    caps.limits.max_buffer_size = u64::from(
        limits
            .maxStorageBufferRange
            .max(limits.maxUniformBufferRange)
            .max(1),
    );
    caps.limits.max_texture_2d_size = limits.maxImageDimension2D.max(1);
    caps.limits.max_texture_array_layers = limits.maxImageArrayLayers.max(1);
    caps.limits.max_color_attachments = limits.maxColorAttachments.max(1);
    caps.limits.max_bind_groups = limits.maxBoundDescriptorSets.clamp(1, 4);
    caps.limits.max_push_constant_bytes = limits.maxPushConstantsSize;
    caps.limits.max_vertex_buffers = limits.maxVertexInputBindings.max(1);
    caps.limits.max_compute_workgroup_size = limits.maxComputeWorkGroupSize;
    caps.limits.uniform_buffer_alignment = u32::try_from(limits.minUniformBufferOffsetAlignment)
        .unwrap_or(u32::MAX)
        .max(1);
    caps.limits.min_storage_buffer_offset_alignment =
        u32::try_from(limits.minStorageBufferOffsetAlignment)
            .unwrap_or(u32::MAX)
            .max(1);
    let timestamp_period = limits.timestampPeriod;
    caps.timestamp_frequency_hz = if timestamp_period > 0.0 && timestamp_period.is_finite() {
        (1_000_000_000.0 / f64::from(timestamp_period)).round() as u64
    } else {
        0
    };
    AdapterInfo {
        backend: BackendKind::Vulkan,
        name: properties.device_name(),
        device_type: match properties.device_type {
            VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU => DeviceType::DiscreteGpu,
            VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU => DeviceType::IntegratedGpu,
            VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU => DeviceType::VirtualGpu,
            VK_PHYSICAL_DEVICE_TYPE_CPU => DeviceType::Cpu,
            _ => DeviceType::Other,
        },
        vendor_id: properties.vendor_id,
        device_id: properties.device_id,
        driver_version: properties.driver_version,
        pipeline_cache_uuid: properties.pipeline_cache_uuid,
        caps,
    }
}

impl BackendInstance for VulkanInstance {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn adapters(&self) -> &[AdapterInfo] {
        &self.adapters
    }

    fn create_device(
        &self,
        adapter_index: usize,
        desc: DeviceDesc,
    ) -> Result<Arc<dyn BackendDevice>, RhiError> {
        let device = self.inner.create_vulkan_device(adapter_index, desc)?;
        Ok(device as Arc<dyn BackendDevice>)
    }
}

fn create_factory(desc: &InstanceDesc) -> Result<Arc<dyn BackendInstance>, RhiError> {
    VulkanInstance::new_with_validation(desc.enable_validation)
        .map(|instance| Arc::new(instance) as Arc<dyn BackendInstance>)
}

/// Register the Vulkan backend factory with the core RHI registry.
pub fn register_backend() -> Result<(), RhiError> {
    resonate_rhi::register_backend(BackendKind::Vulkan, create_factory)
}

/// Register the Vulkan backend and create a Vulkan instance.
pub fn create_instance() -> Result<Instance, RhiError> {
    create_instance_with_validation(false)
}

/// Register the Vulkan backend and create an instance, optionally enabling
/// `VK_LAYER_KHRONOS_validation` and a debug utils messenger when available.
pub fn create_instance_with_validation(enable_validation: bool) -> Result<Instance, RhiError> {
    register_backend()?;
    Instance::new(InstanceDesc::new(BackendKind::Vulkan).with_validation(enable_validation))
}
