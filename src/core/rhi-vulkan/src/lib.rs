//! Vulkan RHI backend built on the raw Vulkan ABI loaded through
//! `resonate-platform` dynamic libraries.

mod convert;
mod device;
mod ffi;
mod instance;
mod loader;
mod validation;

pub use device::VulkanDevice;
pub use instance::{
    VulkanInstance, create_instance, create_instance_with_validation, register_backend,
};
pub use validation::ValidationReport;

use resonate_rhi::{Device, Instance};

/// Access the Vulkan backend instance when the core instance uses Vulkan.
pub fn vulkan_instance(instance: &Instance) -> Option<&VulkanInstance> {
    instance
        .backend_instance()?
        .as_ref()
        .as_any()
        .downcast_ref::<VulkanInstance>()
}

/// Access the Vulkan backend device when the core device uses Vulkan.
pub fn vulkan_device(device: &Device) -> Option<&VulkanDevice> {
    device
        .backend_device()?
        .as_ref()
        .as_any()
        .downcast_ref::<VulkanDevice>()
}
