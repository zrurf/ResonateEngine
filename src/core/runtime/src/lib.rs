//! Core runtime: lifecycle, services, clock, and frame loop

mod build_manifest;
mod callback_gate;
mod capability;
mod clock;
mod console;
mod cvar;
mod extensions;
mod input_bridge;
mod inspection;
mod lifecycle;
mod managed;
mod module;
mod phase_events;
mod phase_router;
mod service;
mod session;
mod settings;
mod settings_migration;
mod settings_store;
mod uri;

use thiserror::Error;

pub use build_manifest::{
    MODULE_BUILD_MANIFEST_SCHEMA, ModuleBuildContributions, ModuleBuildDependency,
    ModuleBuildEntry, ModuleBuildManifest, ModuleBuildManifestError, ModuleBuildModule,
};
pub use callback_gate::{ManagedCallbackGate, ManagedCallbackGuard};
pub use capability::{
    CapabilityDescriptor, CapabilityError, CapabilityRegistry, CapabilitySnapshot,
    HOST_CAPABILITY_IDS,
};
pub use clock::{ClockError, FrameContext, TickContext, WorldClock};
pub use console::{
    ConsoleCommand, ConsoleCommandFlags, ConsoleCommandInfo, ConsoleError, ConsoleRegistry,
};
pub use cvar::{
    CvarChange, CvarDescriptor, CvarError, CvarFlags, CvarRegistry, CvarSubscriptionId, CvarType,
    CvarValue,
};
pub use extensions::{
    ExtensionCardinality, ExtensionContributionInfo, ExtensionError, ExtensionLifecycle,
    ExtensionPointSpec, ExtensionRegistry,
};
pub use input_bridge::{KEYBOARD_DEVICE, PhaseInput, PlatformInputAdapter, map_scan_code};
pub use inspection::RuntimeInspection;
pub use lifecycle::{DisabledModule, InitPhase, Runtime, RuntimeBuilder, RuntimeState};
pub use managed::{ManagedSystemDispatcher, ManagedSystemError};
pub use module::{
    ModuleContributions, ModuleDependency, ModuleDescriptor, ModuleKind, ModuleVersion,
    ModuleVersionError, VersionRequirement,
};
pub use phase_events::{PhaseEventError, PhaseEvents};
pub use phase_router::PhaseRouter;
pub use resonate_diagnostics::{Diagnostics, DiagnosticsLevel, FrameBudgetSnapshot};
pub use service::{ServiceKey, Services};
pub use session::{FrameReport, Session};
pub use settings::{
    SettingChange, SettingDescriptor, SettingError, SettingLayer, SettingScope,
    SettingSubscriptionId, SettingType, SettingValue, SettingValueSource, SettingsApplyReport,
    SettingsRegistry,
};
pub use settings_migration::{
    SettingsDocument, SettingsMigration, SettingsMigrationError, SettingsMigrator,
};
pub use settings_store::{SettingsLoadReport, SettingsStore, SettingsStoreError};
pub use uri::{
    UriSchemeError, UriSchemeInfo, UriSchemeRegistration, UriSchemeRegistry, UriSchemeResolver,
};

/// Errors from runtime lifecycle, services, events, or frame execution.
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Clock(#[from] ClockError),
    #[error(transparent)]
    Ecs(#[from] resonate_ecs::EcsError),
    #[error(transparent)]
    Event(#[from] resonate_events::EventError),
    #[error(transparent)]
    BuildManifest(#[from] ModuleBuildManifestError),
    #[error(transparent)]
    Capability(#[from] CapabilityError),
    #[error(transparent)]
    Console(#[from] ConsoleError),
    #[error(transparent)]
    Cvar(#[from] CvarError),
    #[error(transparent)]
    Extension(#[from] ExtensionError),
    #[error(transparent)]
    Setting(#[from] SettingError),
    #[error(transparent)]
    SettingMigration(#[from] SettingsMigrationError),
    #[error(transparent)]
    SettingsStore(#[from] SettingsStoreError),
    #[error(transparent)]
    UriScheme(#[from] UriSchemeError),
    #[error("service '{name}' v{version} is already registered")]
    ServiceAlreadyRegistered { name: String, version: u32 },
    #[error("service '{name}' v{version} is not registered")]
    ServiceMissing { name: String, version: u32 },
    #[error("service '{name}' v{version} has a different concrete type")]
    ServiceTypeMismatch { name: String, version: u32 },
    #[error("service registry is frozen; cannot register '{name}' v{version}")]
    ServicesFrozen { name: String, version: u32 },
    #[error("module '{module}' failed: {message}")]
    ModuleInitFailed { module: String, message: String },
    #[error("duplicate module name '{0}'")]
    DuplicateModule(String),
    #[error("invalid module descriptor: {message}")]
    InvalidModuleDescriptor { message: String },
    #[error("module '{module}' requires missing dependency '{dependency}'")]
    ModuleDependencyMissing { module: String, dependency: String },
    #[error("module '{module}' requires dependency '{dependency}' {requirement}, found {found}")]
    ModuleVersionMismatch {
        module: String,
        dependency: String,
        requirement: String,
        found: ModuleVersion,
    },
    #[error(
        "module '{module}' in phase {module_phase} depends on '{dependency}' in later phase {dependency_phase}"
    )]
    ModuleDependencyPhase {
        module: String,
        dependency: String,
        module_phase: InitPhase,
        dependency_phase: InitPhase,
    },
    #[error("module dependency cycle detected among: {modules:?}")]
    ModuleDependencyCycle { modules: Vec<String> },
    #[error("module '{module}' depends on disabled module '{dependency}'")]
    ModuleDependencyDisabled { module: String, dependency: String },
    #[error("module '{module}' registered undeclared {kind} '{id}'")]
    ModuleUndeclaredContribution {
        module: String,
        kind: &'static str,
        id: String,
    },
}
