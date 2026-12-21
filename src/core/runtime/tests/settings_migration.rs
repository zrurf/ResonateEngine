use std::collections::BTreeMap;

use resonate_runtime::{
    SettingDescriptor, SettingError, SettingLayer, SettingValue, SettingValueSource,
    SettingsApplyReport, SettingsDocument, SettingsMigration, SettingsMigrationError,
    SettingsMigrator, SettingsRegistry,
};

#[test]
fn settings_documents_migrate_through_explicit_versions() {
    let mut migrator = SettingsMigrator::new(3);
    migrator
        .register(SettingsMigration::new(1, 2, |values| {
            let Some(value) = values.remove("display.mode") else {
                return Err("missing display.mode".into());
            };
            values.insert("render.mode".into(), value);
            Ok(())
        }))
        .unwrap();
    migrator
        .register(SettingsMigration::new(2, 3, |values| {
            let Some(SettingValue::Int(percent)) = values.remove("audio.volume") else {
                return Err("missing integer audio.volume".into());
            };
            values.insert(
                "audio.volume".into(),
                SettingValue::Float(percent as f64 / 100.0),
            );
            Ok(())
        }))
        .unwrap();
    migrator.freeze();
    assert!(migrator.is_frozen());
    assert_eq!(migrator.target_version(), 3);

    let document = SettingsDocument::new(1)
        .with_value("display.mode", SettingValue::String("fullscreen".into()))
        .with_value("audio.volume", SettingValue::Int(50));
    let migrated = migrator.migrate(document).unwrap();
    assert_eq!(migrated.version, 3);
    assert_eq!(
        migrated.values.get("render.mode"),
        Some(&SettingValue::String("fullscreen".into()))
    );
    assert_eq!(
        migrated.values.get("audio.volume"),
        Some(&SettingValue::Float(0.5))
    );
    assert!(!migrated.values.contains_key("display.mode"));

    let current =
        SettingsDocument::new(3).with_value("render.mode", SettingValue::String("windowed".into()));
    assert_eq!(migrator.migrate(current.clone()).unwrap(), current);

    let mut registry = SettingsRegistry::new();
    registry
        .register(SettingDescriptor::new(
            "render.mode",
            SettingValue::String("windowed".into()),
        ))
        .unwrap();
    registry
        .register(SettingDescriptor::new(
            "audio.volume",
            SettingValue::Float(0.25),
        ))
        .unwrap();
    let report = registry
        .apply_document(SettingLayer::User, &migrated)
        .unwrap();
    assert_eq!(
        report,
        SettingsApplyReport {
            applied: 2,
            changed: 2
        }
    );
    assert_eq!(registry.get_string("render.mode").unwrap(), "fullscreen");
    assert_eq!(registry.get_float("audio.volume").unwrap(), 0.5);
    assert_eq!(
        registry.source("render.mode").unwrap(),
        SettingValueSource::Layer(SettingLayer::User)
    );
    let changes = registry.take_changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].name, "audio.volume");
    assert_eq!(changes[1].name, "render.mode");

    let exported = registry.export_layer(SettingLayer::User);
    assert_eq!(exported.len(), 2);
    assert_eq!(
        exported.get("render.mode"),
        migrated.values.get("render.mode")
    );
    let repeated = registry
        .apply_document(SettingLayer::User, &migrated)
        .unwrap();
    assert_eq!(
        repeated,
        SettingsApplyReport {
            applied: 2,
            changed: 0
        }
    );
    assert!(registry.take_changes().is_empty());
}

#[test]
fn settings_migration_errors_are_explicit() {
    let mut migrator = SettingsMigrator::new(3);
    assert!(matches!(
        migrator.register(SettingsMigration::new(2, 2, |_| Ok(()))),
        Err(SettingsMigrationError::InvalidStep { .. })
    ));
    assert!(matches!(
        migrator.register(SettingsMigration::new(3, 4, |_| Ok(()))),
        Err(SettingsMigrationError::InvalidStep { .. })
    ));
    migrator
        .register(SettingsMigration::new(1, 2, |_| Ok(())))
        .unwrap();
    assert!(matches!(
        migrator.register(SettingsMigration::new(1, 3, |_| Ok(()))),
        Err(SettingsMigrationError::DuplicateFrom(1))
    ));
    migrator.freeze();
    assert!(matches!(
        migrator.register(SettingsMigration::new(2, 3, |_| Ok(()))),
        Err(SettingsMigrationError::Frozen)
    ));
    assert!(matches!(
        migrator.migrate(SettingsDocument::new(4)),
        Err(SettingsMigrationError::FutureVersion {
            found: 4,
            supported: 3
        })
    ));
    assert!(matches!(
        migrator.migrate(SettingsDocument::new(1)),
        Err(SettingsMigrationError::MissingPath { from: 2, target: 3 })
    ));

    let mut failing = SettingsMigrator::new(2);
    failing
        .register(SettingsMigration::new(1, 2, |_| Err("boom".into())))
        .unwrap();
    assert!(matches!(
        failing.migrate(SettingsDocument::new(1)),
        Err(SettingsMigrationError::MigrationFailed {
            from: 1,
            to: 2,
            message
        }) if message == "boom"
    ));
}

#[test]
fn applying_persisted_document_validates_atomically_and_respects_layers() {
    let mut registry = SettingsRegistry::new();
    registry
        .register(SettingDescriptor::new(
            "game.name",
            SettingValue::String("default".into()),
        ))
        .unwrap();
    registry
        .register(SettingDescriptor::new(
            "render.gamma",
            SettingValue::Float(1.0),
        ))
        .unwrap();
    registry
        .register(SettingDescriptor::new(
            "render.scale",
            SettingValue::Float(1.0),
        ))
        .unwrap();

    let invalid = SettingsDocument::new(1)
        .with_value("game.name", SettingValue::String("changed".into()))
        .with_value("render.gamma", SettingValue::Float(f64::NAN));
    assert!(matches!(
        registry.apply_document(SettingLayer::User, &invalid),
        Err(SettingError::InvalidValue { .. })
    ));
    assert!(registry.export_layer(SettingLayer::User).is_empty());
    assert!(registry.take_changes().is_empty());

    let unknown = SettingsDocument::new(1).with_value("missing.setting", SettingValue::Bool(true));
    assert!(matches!(
        registry.apply_document(SettingLayer::User, &unknown),
        Err(SettingError::UnknownSetting(name)) if name == "missing.setting"
    ));

    let wrong_type = SettingsDocument::new(1).with_value("render.scale", SettingValue::Int(2));
    assert!(matches!(
        registry.apply_document(SettingLayer::User, &wrong_type),
        Err(SettingError::TypeMismatch { .. })
    ));

    let mut values = BTreeMap::new();
    values.insert("render.scale".into(), SettingValue::Float(1.5));
    registry
        .apply_document(
            SettingLayer::TemporaryOverride,
            &SettingsDocument { version: 1, values },
        )
        .unwrap();
    registry.take_changes();
    let user = SettingsDocument::new(1).with_value("render.scale", SettingValue::Float(2.0));
    let report = registry.apply_document(SettingLayer::User, &user).unwrap();
    assert_eq!(
        report,
        SettingsApplyReport {
            applied: 1,
            changed: 0
        }
    );
    assert_eq!(registry.get_float("render.scale").unwrap(), 1.5);
    assert_eq!(
        registry.source("render.scale").unwrap(),
        SettingValueSource::Layer(SettingLayer::TemporaryOverride)
    );
    assert_eq!(
        registry
            .export_layer(SettingLayer::User)
            .get("render.scale"),
        Some(&SettingValue::Float(2.0))
    );
    assert!(registry.take_changes().is_empty());
}
