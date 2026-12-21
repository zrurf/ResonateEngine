use std::path::PathBuf;

use resonate_platform::{PlatformError, StorageManager, StorageRole};
use resonate_runtime::{
    SettingDescriptor, SettingError, SettingLayer, SettingValue, SettingsDocument,
    SettingsMigration, SettingsMigrationError, SettingsMigrator, SettingsRegistry, SettingsStore,
    SettingsStoreError,
};

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "resonate-settings-store-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn make_registry() -> SettingsRegistry {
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
    registry
        .register(SettingDescriptor::new(
            "window.vsync",
            SettingValue::Bool(true),
        ))
        .unwrap();
    registry
}

fn migrator() -> SettingsMigrator {
    let mut migrator = SettingsMigrator::new(2);
    migrator
        .register(SettingsMigration::new(1, 2, |values| {
            let Some(value) = values.remove("display.mode") else {
                return Err("missing display.mode".into());
            };
            values.insert("render.mode".into(), value);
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
    migrator
}

#[test]
fn settings_store_round_trips_documents_through_platform_storage() {
    let root = temp_root("roundtrip");
    let manager =
        StorageManager::with_roots("Resonate.Tests", [(StorageRole::UserData, root.clone())])
            .unwrap();
    let store = SettingsStore::new(manager, StorageRole::UserData, "settings/game.json");
    assert_eq!(store.role(), StorageRole::UserData);
    assert_eq!(store.relative_path(), "settings/game.json");
    assert_eq!(store.location().unwrap().role, StorageRole::UserData);

    let registry = make_registry();
    let migrated = migrator()
        .migrate(
            SettingsDocument::new(1)
                .with_value("display.mode", SettingValue::String("fullscreen".into()))
                .with_value("audio.volume", SettingValue::Int(50)),
        )
        .unwrap();
    registry
        .apply_document(SettingLayer::User, &migrated)
        .unwrap();
    registry.take_changes();

    let saved = SettingsDocument {
        version: 2,
        values: registry.export_layer(SettingLayer::User),
    };
    let path = store.save(&saved).unwrap();
    assert_eq!(path, root.join("settings").join("game.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"version\": 2"));
    assert!(text.contains("\"type\": \"string\""));
    assert!(text.contains("\"value\": \"fullscreen\""));
    assert!(text.contains("\"type\": \"float\""));
    assert!(text.ends_with('\n'));

    assert_eq!(store.load_raw().unwrap(), Some(saved.clone()));
    assert_eq!(
        store.load_migrated(&migrator()).unwrap(),
        Some(saved.clone())
    );

    let fresh = make_registry();
    let report = store
        .load_and_apply(&fresh, SettingLayer::User, &migrator())
        .unwrap();
    assert!(report.found);
    assert_eq!(report.original_version, 2);
    assert_eq!(report.migrated_version, 2);
    assert_eq!(report.applied.applied, 2);
    assert_eq!(report.applied.changed, 2);
    assert_eq!(fresh.get_string("render.mode").unwrap(), "fullscreen");
    assert_eq!(fresh.get_float("audio.volume").unwrap(), 0.5);
    let changes = fresh.take_changes();
    assert_eq!(changes.len(), 2);

    let empty = SettingsStore::new(
        StorageManager::with_roots("Resonate.Tests", [(StorageRole::Cache, root.join("cache"))])
            .unwrap(),
        StorageRole::Cache,
        "settings/missing.json",
    );
    let missing = empty
        .load_and_apply(&fresh, SettingLayer::User, &migrator())
        .unwrap();
    assert!(!missing.found);
    assert_eq!(missing.applied.applied, 0);
    assert_eq!(missing.applied.changed, 0);
    assert!(empty.load_raw().unwrap().is_none());
    assert!(empty.load_migrated(&migrator()).unwrap().is_none());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn settings_store_migrates_and_reports_errors_without_partial_apply() {
    let root = temp_root("errors");
    let manager =
        StorageManager::with_roots("Resonate.Tests", [(StorageRole::UserData, root.clone())])
            .unwrap();
    let store = SettingsStore::new(manager.clone(), StorageRole::UserData, "game.json");

    let v1 = r#"{
  "version": 1,
  "values": {
    "display.mode": { "type": "string", "value": "exclusive" },
    "audio.volume": { "type": "int", "value": 75 }
  }
}"#;
    manager
        .atomic_write(StorageRole::UserData, "game.json", v1.as_bytes())
        .unwrap();
    let raw = store.load_raw().unwrap().unwrap();
    assert_eq!(raw.version, 1);
    assert_eq!(raw.values.get("audio.volume"), Some(&SettingValue::Int(75)));

    let registry = make_registry();
    let report = store
        .load_and_apply(&registry, SettingLayer::User, &migrator())
        .unwrap();
    assert!(report.found);
    assert_eq!(report.original_version, 1);
    assert_eq!(report.migrated_version, 2);
    assert_eq!(report.applied.applied, 2);
    assert_eq!(report.applied.changed, 2);
    assert_eq!(registry.get_string("render.mode").unwrap(), "exclusive");
    assert_eq!(registry.get_float("audio.volume").unwrap(), 0.75);

    for invalid in [
        "not json",
        r#"{"version": 2, "values": {}, "extra": true}"#,
        r#"{"version": 2, "values": {"render.mode": {"type": "bogus", "value": "x"}}}"#,
        r#"{"version": "two", "values": {}}"#,
    ] {
        manager
            .atomic_write(StorageRole::UserData, "game.json", invalid.as_bytes())
            .unwrap();
        assert!(matches!(
            store.load_raw(),
            Err(SettingsStoreError::Format(_))
        ));
    }
    manager
        .atomic_write(StorageRole::UserData, "game.json", b"\xff\xfe")
        .unwrap();
    assert!(matches!(
        store.load_raw(),
        Err(SettingsStoreError::Format(_))
    ));

    let future = r#"{"version": 4, "values": {}}"#;
    manager
        .atomic_write(StorageRole::UserData, "game.json", future.as_bytes())
        .unwrap();
    let untouched = make_registry();
    untouched.take_changes();
    assert!(matches!(
        store.load_and_apply(&untouched, SettingLayer::User, &migrator()),
        Err(SettingsStoreError::Migration(
            SettingsMigrationError::FutureVersion {
                found: 4,
                supported: 2
            }
        ))
    ));
    assert!(untouched.export_layer(SettingLayer::User).is_empty());
    assert!(untouched.take_changes().is_empty());

    let unknown =
        r#"{"version": 2, "values": {"missing.setting": {"type": "bool", "value": true}}}"#;
    manager
        .atomic_write(StorageRole::UserData, "game.json", unknown.as_bytes())
        .unwrap();
    assert!(matches!(
        store.load_and_apply(&untouched, SettingLayer::User, &migrator()),
        Err(SettingsStoreError::Apply(SettingError::UnknownSetting(_)))
    ));
    assert!(untouched.export_layer(SettingLayer::User).is_empty());
    assert!(untouched.take_changes().is_empty());

    let readonly = SettingsStore::new(
        StorageManager::with_roots(
            "Resonate.Tests",
            [(StorageRole::Install, root.join("install"))],
        )
        .unwrap(),
        StorageRole::Install,
        "game.json",
    );
    assert!(matches!(
        readonly.save(&SettingsDocument::new(2)),
        Err(SettingsStoreError::Storage(PlatformError::StorageReadOnly(
            StorageRole::Install
        )))
    ));

    std::fs::remove_dir_all(root).unwrap();
}
