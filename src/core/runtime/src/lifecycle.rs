//! Phased engine lifecycle, module hooks, rollback, and shutdown

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use resonate_schemas::stable_type_id;

use crate::RuntimeError;
use crate::build_manifest::ModuleBuildManifest;
use crate::capability::CapabilityRegistry;
use crate::console::ConsoleRegistry;
use crate::cvar::CvarRegistry;
use crate::extensions::ExtensionRegistry;
use crate::inspection::RuntimeInspection;
use crate::module::{ModuleContributions, ModuleDescriptor, ModuleVersion};
use crate::service::Services;
use crate::settings::{SettingLayer, SettingsRegistry};
use crate::settings_migration::SettingsMigrator;
use crate::settings_store::{SettingsLoadReport, SettingsStore};
use crate::uri::UriSchemeRegistry;

/// Coarse initialization phase; earlier phases initialize first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InitPhase {
    Core,
    Platform,
    EngineServices,
    RuntimeGame,
    Editor,
}

impl std::fmt::Display for InitPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Core => "Core",
            Self::Platform => "Platform",
            Self::EngineServices => "EngineServices",
            Self::RuntimeGame => "RuntimeGame",
            Self::Editor => "Editor",
        })
    }
}

type InitFn = Box<dyn FnMut(&mut Services) -> Result<(), RuntimeError> + Send>;
type ShutdownFn = Box<dyn FnMut(&Services) + Send>;

struct ModuleEntry {
    descriptor: ModuleDescriptor,
    init: InitFn,
    shutdown: ShutdownFn,
}

/// Lifecycle state of an initialized runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    Running,
    Stopped,
}

/// A module that did not start because it is optional or depends on a disabled module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisabledModule {
    pub id: String,
    pub reason: String,
}

struct PersistedSettings {
    store: SettingsStore,
    layer: SettingLayer,
    migrator: SettingsMigrator,
}

/// Collects module declarations and hooks and initializes them in canonical order.
pub struct RuntimeBuilder {
    modules: BTreeMap<String, ModuleEntry>,
    build_manifest: Option<ModuleBuildManifest>,
    persisted_settings: Option<PersistedSettings>,
}

impl std::fmt::Debug for RuntimeBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeBuilder")
            .field("modules", &self.modules.len())
            .field("has_build_manifest", &self.build_manifest.is_some())
            .field("has_persisted_settings", &self.persisted_settings.is_some())
            .finish()
    }
}

impl Default for RuntimeBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeBuilder {
    pub fn new() -> Self {
        Self {
            modules: BTreeMap::new(),
            build_manifest: None,
            persisted_settings: None,
        }
    }

    /// Attach the Builder-generated module manifest; validated before initialization.
    pub fn with_build_manifest(mut self, manifest: ModuleBuildManifest) -> Self {
        self.build_manifest = Some(manifest);
        self
    }

    /// Load migrated persisted settings into `layer` after modules register settings
    /// and before registries are frozen.
    pub fn with_persisted_settings(
        mut self,
        store: SettingsStore,
        layer: SettingLayer,
        migrator: SettingsMigrator,
    ) -> Self {
        self.persisted_settings = Some(PersistedSettings {
            store,
            layer,
            migrator,
        });
        self
    }

    /// Register a module with a default descriptor; duplicate names are rejected.
    pub fn add_module<F, G>(
        &mut self,
        name: impl Into<String>,
        phase: InitPhase,
        init: F,
        shutdown: G,
    ) -> Result<(), RuntimeError>
    where
        F: FnMut(&mut Services) -> Result<(), RuntimeError> + Send + 'static,
        G: FnMut(&Services) + Send + 'static,
    {
        let name = name.into();
        let descriptor = ModuleDescriptor::new(name, ModuleVersion::new(0, 1, 0), phase);
        self.register_module(descriptor, init, shutdown)
    }

    /// Register a module with an explicit descriptor.
    pub fn register_module<F, G>(
        &mut self,
        descriptor: ModuleDescriptor,
        init: F,
        shutdown: G,
    ) -> Result<(), RuntimeError>
    where
        F: FnMut(&mut Services) -> Result<(), RuntimeError> + Send + 'static,
        G: FnMut(&Services) + Send + 'static,
    {
        if descriptor.id.trim().is_empty() {
            return Err(RuntimeError::InvalidModuleDescriptor {
                message: "module id must not be empty".into(),
            });
        }
        for dependency in &descriptor.dependencies {
            if dependency.id.trim().is_empty() {
                return Err(RuntimeError::InvalidModuleDescriptor {
                    message: format!("module '{}' has an empty dependency id", descriptor.id),
                });
            }
        }
        if self.modules.contains_key(&descriptor.id) {
            return Err(RuntimeError::DuplicateModule(descriptor.id));
        }
        let name = descriptor.id.clone();
        self.modules.insert(
            name,
            ModuleEntry {
                descriptor,
                init: Box::new(init),
                shutdown: Box::new(shutdown),
            },
        );
        Ok(())
    }

    /// Validate the module graph, initialize modules in dependency order, and freeze services.
    pub fn start(mut self) -> Result<Runtime, RuntimeError> {
        let build_manifest = self.build_manifest.take();
        let persisted_settings = self.persisted_settings.take();
        if let Some(manifest) = &build_manifest {
            manifest.validate()?;
            let descriptors: Vec<ModuleDescriptor> = self
                .modules
                .values()
                .map(|entry| entry.descriptor.clone())
                .collect();
            manifest.validate_runtime_modules(&descriptors)?;
        }
        let order = resolve_order(&self.modules)?;
        let mut services = Services::new();
        let mut initialized: Vec<(String, ShutdownFn)> = Vec::new();
        let mut active_modules = Vec::new();
        let mut disabled_modules = Vec::new();
        let mut disabled_reasons: BTreeMap<String, String> = BTreeMap::new();

        for id in order {
            let entry = self
                .modules
                .remove(&id)
                .expect("resolved module order references registered module");
            let ModuleEntry {
                descriptor,
                mut init,
                shutdown,
            } = entry;
            let name = descriptor.id.clone();

            if let Some(dependency) = descriptor.dependencies.iter().find(|dependency| {
                !dependency.optional && disabled_reasons.contains_key(&dependency.id)
            }) {
                let reason = format!("required dependency '{}' is disabled", dependency.id);
                if descriptor.optional {
                    disabled_reasons.insert(name.clone(), reason.clone());
                    disabled_modules.push(DisabledModule { id: name, reason });
                    continue;
                }
                rollback(initialized, &services);
                return Err(RuntimeError::ModuleDependencyDisabled {
                    module: name,
                    dependency: dependency.id.clone(),
                });
            }

            let services_mark = services.mark();
            let extensions_snapshot = services.extensions().snapshot();
            let uri_schemes_snapshot = services.uri_schemes().snapshot();
            let cvars_snapshot = services.cvars().snapshot();
            let console_snapshot = services.console().snapshot();
            let settings_snapshot = services.settings().snapshot();
            let capabilities_snapshot = services.capabilities().snapshot_state();
            let before_contributions = ContributionSnapshot::capture(&services);
            let result = match init(&mut services) {
                Ok(()) => {
                    let after = ContributionSnapshot::capture(&services);
                    before_contributions.validate(&after, &descriptor.contributions, &name)
                }
                Err(error) => Err(RuntimeError::ModuleInitFailed {
                    module: name.clone(),
                    message: error.to_string(),
                }),
            };
            match result {
                Ok(()) => {
                    active_modules.push(name.clone());
                    initialized.push((name, shutdown));
                }
                Err(error) if descriptor.optional => {
                    services.rollback_to(services_mark);
                    services.extensions_mut().restore(extensions_snapshot);
                    services.uri_schemes_mut().restore(uri_schemes_snapshot);
                    services.cvars_mut().restore(cvars_snapshot);
                    services.console_mut().restore(console_snapshot);
                    services.settings_mut().restore(settings_snapshot);
                    services.capabilities_mut().restore(capabilities_snapshot);
                    let reason = format!("initialization failed: {error}");
                    disabled_reasons.insert(name.clone(), reason.clone());
                    disabled_modules.push(DisabledModule { id: name, reason });
                }
                Err(error) => {
                    rollback(initialized, &services);
                    return Err(error);
                }
            }
        }

        let settings_load_report = match persisted_settings {
            Some(persisted) => match persisted.store.load_and_apply(
                services.settings(),
                persisted.layer,
                &persisted.migrator,
            ) {
                Ok(report) => Some(report),
                Err(error) => {
                    rollback(initialized, &services);
                    return Err(RuntimeError::SettingsStore(error));
                }
            },
            None => None,
        };
        services.freeze();
        Ok(Runtime {
            services: Arc::new(services),
            shutdowns: initialized,
            state: RuntimeState::Running,
            active_modules,
            disabled_modules,
            build_manifest,
            settings_load_report,
        })
    }
}

fn rollback(initialized: Vec<(String, ShutdownFn)>, services: &Services) {
    for (_, mut shutdown) in initialized.into_iter().rev() {
        shutdown(services);
    }
}

struct ContributionSnapshot {
    services: BTreeSet<String>,
    extension_points: BTreeSet<String>,
    extension_contributions: BTreeMap<(String, String), String>,
    uri_schemes: BTreeSet<String>,
    cvars: BTreeSet<String>,
    console_commands: BTreeSet<String>,
    settings: BTreeSet<String>,
    capabilities: BTreeSet<String>,
}

impl ContributionSnapshot {
    fn capture(services: &Services) -> Self {
        Self {
            services: services
                .service_keys()
                .into_iter()
                .map(|key| key.name)
                .collect(),
            extension_points: services
                .extensions()
                .point_specs()
                .into_iter()
                .map(|spec| spec.id)
                .collect(),
            extension_contributions: services
                .extensions()
                .contribution_infos()
                .into_iter()
                .map(|info| ((info.point_id, info.key), info.source))
                .collect(),
            uri_schemes: services
                .uri_schemes()
                .schemes()
                .into_iter()
                .map(|info| info.scheme)
                .collect(),
            cvars: services.cvars().names().into_iter().collect(),
            console_commands: services.console().names().into_iter().collect(),
            settings: services.settings().names().into_iter().collect(),
            capabilities: services
                .capabilities()
                .definitions()
                .into_iter()
                .map(|descriptor| descriptor.id)
                .collect(),
        }
    }

    fn validate(
        &self,
        after: &Self,
        contributions: &ModuleContributions,
        module: &str,
    ) -> Result<(), RuntimeError> {
        for service in after.services.difference(&self.services) {
            if !contributions.services.contains(service) {
                return Err(undeclared(module, "service", service));
            }
        }
        for point in after.extension_points.difference(&self.extension_points) {
            if !contributions.extension_points.contains(point) {
                return Err(undeclared(module, "extension point", point));
            }
        }
        for ((point, key), source) in &after.extension_contributions {
            let unchanged = self
                .extension_contributions
                .get(&(point.clone(), key.clone()))
                .is_some_and(|existing| existing == source);
            if unchanged {
                continue;
            }
            let declared = contributions.extension_contributions.iter().any(
                |(declared_point, declared_key)| declared_point == point && declared_key == key,
            );
            if !declared {
                return Err(undeclared(
                    module,
                    "extension contribution",
                    &format!("{point}:{key}"),
                ));
            }
        }
        for scheme in after.uri_schemes.difference(&self.uri_schemes) {
            if !contributions.uri_schemes.contains(scheme) {
                return Err(undeclared(module, "URI scheme", scheme));
            }
        }
        for cvar in after.cvars.difference(&self.cvars) {
            if !contributions.cvars.contains(cvar) {
                return Err(undeclared(module, "CVar", cvar));
            }
        }
        for command in after.console_commands.difference(&self.console_commands) {
            if !contributions.console_commands.contains(command) {
                return Err(undeclared(module, "console command", command));
            }
        }
        for setting in after.settings.difference(&self.settings) {
            if !contributions.settings.contains(setting) {
                return Err(undeclared(module, "setting", setting));
            }
        }
        for capability in after.capabilities.difference(&self.capabilities) {
            if !contributions.capabilities.contains(capability) {
                return Err(undeclared(module, "capability", capability));
            }
        }
        Ok(())
    }
}

fn undeclared(module: &str, kind: &'static str, id: &str) -> RuntimeError {
    RuntimeError::ModuleUndeclaredContribution {
        module: module.to_string(),
        kind,
        id: id.to_string(),
    }
}

type OrderKey = (InitPhase, u64, String);

fn resolve_order(modules: &BTreeMap<String, ModuleEntry>) -> Result<Vec<String>, RuntimeError> {
    let mut indegree: BTreeMap<String, usize> = modules.keys().cloned().map(|id| (id, 0)).collect();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (id, entry) in modules {
        let mut seen = BTreeSet::new();
        for dependency in &entry.descriptor.dependencies {
            let Some(target) = modules.get(&dependency.id) else {
                if dependency.optional {
                    continue;
                }
                return Err(RuntimeError::ModuleDependencyMissing {
                    module: id.clone(),
                    dependency: dependency.id.clone(),
                });
            };
            if !dependency.requirement.matches(target.descriptor.version) {
                return Err(RuntimeError::ModuleVersionMismatch {
                    module: id.clone(),
                    dependency: dependency.id.clone(),
                    requirement: dependency.requirement.to_string(),
                    found: target.descriptor.version,
                });
            }
            if target.descriptor.phase > entry.descriptor.phase {
                return Err(RuntimeError::ModuleDependencyPhase {
                    module: id.clone(),
                    dependency: dependency.id.clone(),
                    module_phase: entry.descriptor.phase,
                    dependency_phase: target.descriptor.phase,
                });
            }
            if seen.insert(dependency.id.clone()) {
                *indegree
                    .get_mut(id)
                    .expect("module id is part of indegree map") += 1;
                dependents
                    .entry(dependency.id.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
    }

    let mut ready: BTreeSet<OrderKey> = BTreeSet::new();
    for (id, degree) in indegree.iter() {
        if *degree == 0 {
            let phase = modules
                .get(id)
                .expect("indegree module exists")
                .descriptor
                .phase;
            ready.insert((phase, stable_type_id(id), id.clone()));
        }
    }

    let mut order = Vec::with_capacity(modules.len());
    while let Some(key) = ready.pop_first() {
        let id = key.2;
        order.push(id.clone());
        if let Some(children) = dependents.get(&id) {
            for child in children {
                let degree = indegree
                    .get_mut(child)
                    .expect("dependent module exists in indegree map");
                *degree -= 1;
                if *degree == 0 {
                    let phase = modules
                        .get(child)
                        .expect("dependent module exists")
                        .descriptor
                        .phase;
                    ready.insert((phase, stable_type_id(child), child.clone()));
                }
            }
        }
    }

    if order.len() != modules.len() {
        let resolved: BTreeSet<&String> = order.iter().collect();
        let cycle_modules: Vec<String> = modules
            .keys()
            .filter(|id| !resolved.contains(id))
            .cloned()
            .collect();
        return Err(RuntimeError::ModuleDependencyCycle {
            modules: cycle_modules,
        });
    }
    Ok(order)
}

/// Initialized engine runtime with immutable services and ordered shutdown.
pub struct Runtime {
    services: Arc<Services>,
    shutdowns: Vec<(String, ShutdownFn)>,
    state: RuntimeState,
    active_modules: Vec<String>,
    disabled_modules: Vec<DisabledModule>,
    build_manifest: Option<ModuleBuildManifest>,
    settings_load_report: Option<SettingsLoadReport>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field("services", &self.services.len())
            .field("modules", &self.shutdowns.len())
            .field("disabled_modules", &self.disabled_modules.len())
            .field("state", &self.state)
            .field("has_build_manifest", &self.build_manifest.is_some())
            .field(
                "has_settings_load_report",
                &self.settings_load_report.is_some(),
            )
            .finish()
    }
}

impl Runtime {
    pub fn state(&self) -> RuntimeState {
        self.state
    }

    pub fn services(&self) -> &Services {
        &self.services
    }

    /// Module IDs that initialized successfully, in initialization order.
    pub fn active_modules(&self) -> &[String] {
        &self.active_modules
    }

    /// Optional modules disabled by initialization failure or a disabled dependency.
    pub fn disabled_modules(&self) -> &[DisabledModule] {
        &self.disabled_modules
    }

    pub fn extensions(&self) -> &ExtensionRegistry {
        self.services.extensions()
    }

    pub fn uri_schemes(&self) -> &UriSchemeRegistry {
        self.services.uri_schemes()
    }

    pub fn cvars(&self) -> &CvarRegistry {
        self.services.cvars()
    }

    pub fn console(&self) -> &ConsoleRegistry {
        self.services.console()
    }

    pub fn settings(&self) -> &SettingsRegistry {
        self.services.settings()
    }

    pub fn capabilities(&self) -> &CapabilityRegistry {
        self.services.capabilities()
    }

    pub fn build_manifest(&self) -> Option<&ModuleBuildManifest> {
        self.build_manifest.as_ref()
    }

    /// Outcome of loading persisted settings configured on the builder, if any.
    pub fn settings_load_report(&self) -> Option<&SettingsLoadReport> {
        self.settings_load_report.as_ref()
    }

    /// Capture module, service, and registry metadata for diagnostics/tooling.
    pub fn inspect(&self) -> RuntimeInspection {
        RuntimeInspection {
            state: self.state,
            active_modules: self.active_modules.clone(),
            disabled_modules: self.disabled_modules.clone(),
            services: self.services.service_keys(),
            extension_points: self.services.extensions().point_specs(),
            extension_contributions: self.services.extensions().contribution_infos(),
            uri_schemes: self.services.uri_schemes().schemes(),
            cvars: self.services.cvars().descriptors(),
            console_commands: self.services.console().infos(),
            settings: self.services.settings().descriptors(),
            capability_definitions: self.services.capabilities().definitions(),
            capabilities: self.services.capabilities().snapshot(),
            build_manifest: self.build_manifest.clone(),
        }
    }

    pub fn resolve<T>(&self, name: &str, version: u32) -> Result<Arc<T>, RuntimeError>
    where
        T: std::any::Any + Send + Sync,
    {
        self.services.resolve(name, version)
    }

    /// Run module shutdown hooks in reverse initialization order.
    pub fn shutdown(mut self) -> Result<(), RuntimeError> {
        for (_, shutdown) in self.shutdowns.drain(..).rev() {
            let mut shutdown = shutdown;
            shutdown(&self.services);
        }
        self.state = RuntimeState::Stopped;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn initializes_in_phase_and_stable_name_order_then_shuts_down_reverse() {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut builder = RuntimeBuilder::new();
        let l = log.clone();
        builder
            .add_module(
                "zeta",
                InitPhase::RuntimeGame,
                move |_| {
                    l.lock().unwrap().push("init:zeta".into());
                    Ok(())
                },
                {
                    let l = log.clone();
                    move |_| l.lock().unwrap().push("shutdown:zeta".into())
                },
            )
            .unwrap();
        let l = log.clone();
        builder
            .register_module(
                ModuleDescriptor::new("core", ModuleVersion::new(0, 1, 0), InitPhase::Core)
                    .with_contributions(ModuleContributions::new().service("clock")),
                move |services| {
                    l.lock().unwrap().push("init:core".into());
                    services.provide("clock", 1, 42u64)?;
                    Ok(())
                },
                {
                    let l = log.clone();
                    move |_| l.lock().unwrap().push("shutdown:core".into())
                },
            )
            .unwrap();
        let l = log.clone();
        builder
            .add_module(
                "alpha",
                InitPhase::RuntimeGame,
                move |_| {
                    l.lock().unwrap().push("init:alpha".into());
                    Ok(())
                },
                {
                    let l = log.clone();
                    move |_| l.lock().unwrap().push("shutdown:alpha".into())
                },
            )
            .unwrap();

        let runtime = builder.start().unwrap();
        assert_eq!(runtime.state(), RuntimeState::Running);
        assert!(runtime.services().is_frozen());
        assert_eq!(*runtime.resolve::<u64>("clock", 1).unwrap(), 42);
        runtime.shutdown().unwrap();

        let entries = log.lock().unwrap().clone();
        assert_eq!(entries[0], "init:core");
        assert!(entries[1..3].contains(&"init:alpha".to_string()));
        assert!(entries[1..3].contains(&"init:zeta".to_string()));
        let expected_shutdown = |init: &str| init.replacen("init:", "shutdown:", 1);
        assert_eq!(entries[3], expected_shutdown(&entries[2]));
        assert_eq!(entries[4], expected_shutdown(&entries[1]));
        assert_eq!(entries[5], "shutdown:core");
    }

    #[test]
    fn failed_init_rolls_back_previous_modules() {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut builder = RuntimeBuilder::new();
        let l = log.clone();
        builder
            .add_module(
                "first",
                InitPhase::Core,
                move |_| {
                    l.lock().unwrap().push("init:first".into());
                    Ok(())
                },
                {
                    let l = log.clone();
                    move |_| l.lock().unwrap().push("shutdown:first".into())
                },
            )
            .unwrap();
        builder
            .add_module(
                "second",
                InitPhase::Platform,
                move |_| {
                    Err(RuntimeError::ModuleInitFailed {
                        module: "second".into(),
                        message: "boom".into(),
                    })
                },
                move |_| {},
            )
            .unwrap();
        assert!(matches!(
            builder.start(),
            Err(RuntimeError::ModuleInitFailed { .. })
        ));
        assert_eq!(*log.lock().unwrap(), vec!["init:first", "shutdown:first"]);
        assert!(builder_duplicate_is_rejected());
    }

    fn builder_duplicate_is_rejected() -> bool {
        let mut builder = RuntimeBuilder::new();
        builder
            .add_module("x", InitPhase::Core, |_| Ok(()), |_| {})
            .unwrap();
        matches!(
            builder.add_module("x", InitPhase::Core, |_| Ok(()), |_| {}),
            Err(RuntimeError::DuplicateModule(_))
        )
    }
}
