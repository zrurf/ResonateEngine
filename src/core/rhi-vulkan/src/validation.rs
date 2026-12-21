//! Vulkan validation-layer diagnostics collected from debug utils callbacks.

use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::ffi::{
    VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT, VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,
    VkDebugUtilsMessengerCallbackDataEXT,
};

/// Aggregated validation-layer messages delivered through the Vulkan debug
/// utils messenger. The report is safe to read from host threads while the
/// messenger callback updates it.
#[derive(Debug, Default)]
pub struct ValidationReport {
    errors: AtomicU64,
    warnings: AtomicU64,
    last_message: Mutex<Option<String>>,
}

impl ValidationReport {
    pub fn error_count(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    pub fn warning_count(&self) -> u64 {
        self.warnings.load(Ordering::Relaxed)
    }

    pub fn last_message(&self) -> Option<String> {
        self.last_message.lock().clone()
    }

    fn record(&self, severity: u32, message: String) {
        if severity & VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT != 0 {
            self.errors.fetch_add(1, Ordering::Relaxed);
        } else if severity & VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT != 0 {
            self.warnings.fetch_add(1, Ordering::Relaxed);
        } else {
            return;
        }
        if let Some(mut slot) = self.last_message.try_lock() {
            *slot = Some(message);
        }
    }
}

/// Debug utils callback installed when validation is enabled. Errors and
/// warnings are counted; the callback always returns `VK_FALSE` so validation
/// remains non-fatal and the host can inspect the report.
pub(crate) unsafe extern "system" fn validation_callback(
    severity: u32,
    _message_type: u32,
    callback_data: *const VkDebugUtilsMessengerCallbackDataEXT,
    user_data: *mut std::ffi::c_void,
) -> u32 {
    if user_data.is_null() || callback_data.is_null() {
        return 0;
    }
    let report = unsafe { &*(user_data as *const ValidationReport) };
    let message = unsafe {
        let data = &*callback_data;
        if data.p_message.is_null() {
            "Vulkan validation message without text".to_string()
        } else {
            let text = CStr::from_ptr(data.p_message).to_string_lossy();
            let mut message = text.into_owned();
            if message.len() > 2048 {
                message.truncate(2048);
                message.push_str("...");
            }
            message
        }
    };
    report.record(severity, message);
    0
}
