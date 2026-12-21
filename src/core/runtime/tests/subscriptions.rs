use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use resonate_runtime::{
    CvarDescriptor, CvarRegistry, CvarValue, InitPhase, ModuleContributions, ModuleDescriptor,
    ModuleVersion, RuntimeBuilder, SettingDescriptor, SettingLayer, SettingValue,
    SettingValueSource, SettingsRegistry,
};

#[test]
fn cvar_subscriptions_dispatch_on_safe_point_and_support_unsubscribe() {
    let mut registry = CvarRegistry::new();
    registry
        .register(CvarDescriptor::new(
            "render.enabled",
            CvarValue::Bool(false),
        ))
        .unwrap();
    registry
        .register(CvarDescriptor::new("render.scale", CvarValue::Float(1.0)))
        .unwrap();

    let all = Arc::new(Mutex::new(Vec::<String>::new()));
    let all_log = Arc::clone(&all);
    let all_id = registry.subscribe(None, move |change| {
        all_log
            .lock()
            .unwrap()
            .push(format!("{}={}", change.name, change.new));
    });
    let specific = Arc::new(Mutex::new(Vec::<String>::new()));
    let specific_log = Arc::clone(&specific);
    let specific_id = registry.subscribe(Some("render.enabled"), move |change| {
        specific_log
            .lock()
            .unwrap()
            .push(format!("{}:{}", change.old, change.new));
    });
    assert_eq!(registry.subscription_count(), 2);

    assert!(registry.set_text("render.enabled", "true").unwrap());
    assert!(!registry.set_text("render.enabled", "true").unwrap());
    assert!(registry.set_text("render.scale", "2.0").unwrap());
    assert!(all.lock().unwrap().is_empty());
    assert!(specific.lock().unwrap().is_empty());

    assert_eq!(registry.dispatch_changes(), 2);
    assert_eq!(
        *all.lock().unwrap(),
        vec!["render.enabled=true", "render.scale=2"]
    );
    assert_eq!(*specific.lock().unwrap(), vec!["false:true"]);
    assert_eq!(registry.dispatch_changes(), 0);

    assert!(registry.unsubscribe(specific_id));
    assert!(!registry.unsubscribe(specific_id));
    assert_eq!(registry.subscription_count(), 1);
    assert!(registry.set_text("render.enabled", "false").unwrap());
    assert_eq!(registry.dispatch_changes(), 1);
    assert_eq!(*specific.lock().unwrap(), vec!["false:true"]);
    assert_eq!(
        all.lock().unwrap().last().map(String::as_str),
        Some("render.enabled=false")
    );
    assert!(registry.unsubscribe(all_id));
}

#[test]
fn cvar_listener_can_reenter_registry_without_deadlock() {
    let registry = Arc::new({
        let mut raw = CvarRegistry::new();
        raw.register(CvarDescriptor::new("core.flag", CvarValue::Bool(false)))
            .unwrap();
        raw
    });
    let seen = Arc::new(Mutex::new(Vec::<bool>::new()));
    let seen_log = Arc::clone(&seen);
    let reenter = Arc::clone(&registry);
    registry.subscribe(Some("core.flag"), move |change| {
        if let CvarValue::Bool(value) = change.new {
            seen_log.lock().unwrap().push(value);
            if value {
                reenter.set_text("core.flag", "false").unwrap();
            }
        }
    });
    assert!(registry.set_text("core.flag", "true").unwrap());
    assert_eq!(registry.dispatch_changes(), 1);
    assert_eq!(*seen.lock().unwrap(), vec![true]);
    assert_eq!(registry.dispatch_changes(), 1);
    assert_eq!(*seen.lock().unwrap(), vec![true, false]);
    assert_eq!(registry.dispatch_changes(), 0);
}

#[test]
fn setting_subscriptions_trace_effective_changes_and_ignore_shadowed_layers() {
    let mut registry = SettingsRegistry::new();
    registry
        .register(SettingDescriptor::new(
            "render.quality",
            SettingValue::String("medium".into()),
        ))
        .unwrap();
    let changes = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&changes);
    let id = registry.subscribe(Some("render.quality"), move |change| {
        assert_eq!(change.name, "render.quality");
        log.lock().unwrap().push(format!(
            "{}->{} ({:?})",
            change.old, change.new, change.source
        ));
    });

    assert!(
        registry
            .set_text(SettingLayer::Project, "render.quality", "high")
            .unwrap()
    );
    assert!(
        registry
            .set_text(SettingLayer::User, "render.quality", "ultra")
            .unwrap()
    );
    assert!(
        !registry
            .set_text(SettingLayer::ModuleDefaults, "render.quality", "low")
            .unwrap()
    );
    assert_eq!(registry.dispatch_changes(), 2);
    assert_eq!(
        *changes.lock().unwrap(),
        vec!["medium->high (Layer(Project))", "high->ultra (Layer(User))"]
    );

    assert!(
        registry
            .clear(SettingLayer::User, "render.quality")
            .unwrap()
    );
    assert_eq!(registry.dispatch_changes(), 1);
    assert_eq!(
        changes.lock().unwrap().last().map(String::as_str),
        Some("ultra->high (Layer(Project))")
    );
    assert_eq!(
        registry.source("render.quality").unwrap(),
        SettingValueSource::Layer(SettingLayer::Project)
    );

    registry.freeze();
    let late_changes = Arc::new(AtomicUsize::new(0));
    let late_counter = Arc::clone(&late_changes);
    let late_id = registry.subscribe(None, move |_| {
        late_counter.fetch_add(1, Ordering::SeqCst);
    });
    assert!(
        registry
            .set_text(SettingLayer::User, "render.quality", "cinematic")
            .unwrap()
    );
    assert_eq!(registry.dispatch_changes(), 1);
    assert_eq!(late_changes.load(Ordering::SeqCst), 1);
    assert!(registry.unsubscribe(id));
    assert!(registry.unsubscribe(late_id));
}

#[test]
fn runtime_rolls_back_subscriptions_from_failed_optional_module() {
    let optional_events = Arc::new(AtomicUsize::new(0));
    let optional_counter = Arc::clone(&optional_events);
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(
                    ModuleContributions::new()
                        .cvar("core.flag")
                        .setting("core.quality"),
                ),
            |services| {
                services
                    .cvars_mut()
                    .register(CvarDescriptor::new("core.flag", CvarValue::Bool(false)))?;
                services.settings_mut().register(SettingDescriptor::new(
                    "core.quality",
                    SettingValue::String("low".into()),
                ))?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new(
                "optional",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional(),
            move |services| {
                let cvar_counter = Arc::clone(&optional_counter);
                services.cvars().subscribe(Some("core.flag"), move |_| {
                    cvar_counter.fetch_add(1, Ordering::SeqCst);
                });
                let counter = Arc::clone(&optional_counter);
                services
                    .settings()
                    .subscribe(Some("core.quality"), move |_| {
                        counter.fetch_add(1, Ordering::SeqCst);
                    });
                Err(resonate_runtime::RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert_eq!(runtime.cvars().subscription_count(), 0);
    assert_eq!(runtime.settings().subscription_count(), 0);
    assert!(runtime.cvars().set_text("core.flag", "true").unwrap());
    assert!(
        runtime
            .settings()
            .set_text(SettingLayer::Project, "core.quality", "high")
            .unwrap()
    );
    assert_eq!(runtime.cvars().dispatch_changes(), 1);
    assert_eq!(runtime.settings().dispatch_changes(), 1);
    assert_eq!(optional_events.load(Ordering::SeqCst), 0);

    let runtime_events = Arc::new(AtomicUsize::new(0));
    let runtime_counter = Arc::clone(&runtime_events);
    runtime.cvars().subscribe(None, move |_| {
        runtime_counter.fetch_add(1, Ordering::SeqCst);
    });
    assert!(runtime.cvars().set_text("core.flag", "false").unwrap());
    assert_eq!(runtime.cvars().dispatch_changes(), 1);
    assert_eq!(runtime_events.load(Ordering::SeqCst), 1);
    runtime.shutdown().unwrap();
}
