//! Vulkan validation-layer diagnostics collected from debug utils callbacks.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use resonate_rhi::{RhiDiagnostic, RhiDiagnosticSeverity};

use crate::ffi::{
    VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT, VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,
    VkDebugUtilsMessengerCallbackDataEXT,
};

const MAX_PENDING_DIAGNOSTICS: usize = 256;

/// Aggregated validation-layer messages delivered through the Vulkan debug
/// utils messenger. The report is safe to read from host threads while the
/// messenger callback updates it.
#[derive(Debug, Default)]
pub struct ValidationReport {
    errors: AtomicU64,
    warnings: AtomicU64,
    last_message: Mutex<Option<String>>,
    pending: Mutex<VecDeque<RhiDiagnostic>>,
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

    /// Drain queued validation messages for forwarding to engine diagnostics.
    pub fn drain_messages(&self) -> Vec<RhiDiagnostic> {
        self.pending.lock().drain(..).collect()
    }

    fn record(&self, severity: u32, message: String) {
        let diagnostic_severity = if severity & VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT != 0 {
            self.errors.fetch_add(1, Ordering::Relaxed);
            RhiDiagnosticSeverity::Error
        } else if severity & VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT != 0 {
            self.warnings.fetch_add(1, Ordering::Relaxed);
            RhiDiagnosticSeverity::Warning
        } else {
            return;
        };
        {
            let mut pending = self.pending.lock();
            while pending.len() >= MAX_PENDING_DIAGNOSTICS {
                pending.pop_front();
            }
            pending.push_back(RhiDiagnostic {
                severity: diagnostic_severity,
                message: message.clone(),
            });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_report_drains_bounded_diagnostics() {
        let report = ValidationReport::default();
        report.record(
            VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,
            "first warning".to_string(),
        );
        report.record(
            VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT,
            "second error".to_string(),
        );
        let drained = report.drain_messages();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].severity, RhiDiagnosticSeverity::Warning);
        assert_eq!(drained[0].message, "first warning");
        assert_eq!(drained[1].severity, RhiDiagnosticSeverity::Error);
        assert_eq!(drained[1].message, "second error");
        assert!(report.drain_messages().is_empty());
        assert_eq!(report.error_count(), 1);
        assert_eq!(report.warning_count(), 1);
        assert_eq!(report.last_message().as_deref(), Some("second error"));
    }
}
