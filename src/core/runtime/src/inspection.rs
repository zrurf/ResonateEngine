//! Point-in-time runtime diagnostics snapshot

use std::sync::Arc;

use crate::build_manifest::ModuleBuildManifest;
use crate::capability::{CapabilityDescriptor, CapabilitySnapshot};
use crate::console::ConsoleCommandInfo;
use crate::cvar::CvarDescriptor;
use crate::extensions::{ExtensionContributionInfo, ExtensionPointSpec};
use crate::lifecycle::{DisabledModule, RuntimeState};
use crate::service::ServiceKey;
use crate::settings::SettingDescriptor;
use crate::uri::UriSchemeInfo;

/// Structured snapshot of runtime modules and frozen registries for diagnostics/tooling.
#[derive(Debug, Clone)]
pub struct RuntimeInspection {
    pub state: RuntimeState,
    pub active_modules: Vec<String>,
    pub disabled_modules: Vec<DisabledModule>,
    pub services: Vec<ServiceKey>,
    pub extension_points: Vec<ExtensionPointSpec>,
    pub extension_contributions: Vec<ExtensionContributionInfo>,
    pub uri_schemes: Vec<UriSchemeInfo>,
    pub cvars: Vec<CvarDescriptor>,
    pub console_commands: Vec<ConsoleCommandInfo>,
    pub settings: Vec<SettingDescriptor>,
    pub capability_definitions: Vec<CapabilityDescriptor>,
    pub capabilities: Arc<CapabilitySnapshot>,
    pub build_manifest: Option<ModuleBuildManifest>,
}
