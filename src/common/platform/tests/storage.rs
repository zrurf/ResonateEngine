use std::fs;
use std::path::PathBuf;

use resonate_platform::{
    PlatformError, StorageCapabilities, StorageIoKind, StorageManager, StorageOpenOptions,
    StorageRole, StorageSeekOrigin,
};

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "resonate-platform-storage-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn storage_resolves_roles_rejects_escapes_and_reports_metadata() {
    let root = temp_root("resolve");
    let install_root = root.join("install");
    let user_root = root.join("user");
    let manager = StorageManager::with_roots(
        "Test.Game",
        [
            (StorageRole::Install, install_root.clone()),
            (StorageRole::UserData, user_root.clone()),
            (StorageRole::Cache, root.join("cache")),
        ],
    )
    .unwrap();
    assert_eq!(manager.app_id(), "Test.Game");
    assert_eq!(
        manager
            .resolve(StorageRole::UserData, "settings/game.toml")
            .unwrap(),
        user_root.join("settings").join("game.toml")
    );
    assert_eq!(
        manager
            .resolve(StorageRole::Install, "content\\pack.bin")
            .unwrap(),
        install_root.join("content").join("pack.bin")
    );
    assert_eq!(
        manager.resolve(StorageRole::UserData, ".").unwrap(),
        user_root
    );

    for invalid in [
        "../escape",
        "a/../../escape",
        "/absolute",
        "\\absolute",
        "C:/abs",
        "a/b:c",
        "a\0b",
    ] {
        assert!(
            matches!(
                manager.resolve(StorageRole::UserData, invalid),
                Err(PlatformError::InvalidStoragePath(_))
            ),
            "path {invalid:?} should be rejected"
        );
    }
    assert!(matches!(
        manager.resolve(StorageRole::External, "x"),
        Err(PlatformError::StorageRoleUnavailable(StorageRole::External))
    ));
    let install = manager.location(StorageRole::Install).unwrap();
    assert!(install.read_only);
    assert!(!install.external);
    let user = manager.location(StorageRole::UserData).unwrap();
    assert!(!user.read_only);
    assert!(user.backed_up);
    let capabilities: StorageCapabilities = manager.capabilities();
    assert!(capabilities.atomic_replace);
    assert_eq!(capabilities.replace_open_files, !cfg!(windows));
    assert_eq!(capabilities.directory_fsync, cfg!(unix));
    assert!(capabilities.memory_map);
    assert!(!capabilities.directory_watch);
    assert!(matches!(
        StorageManager::new("../bad"),
        Err(PlatformError::InvalidStorageAppId(_))
    ));
    assert!(matches!(
        StorageManager::new(""),
        Err(PlatformError::InvalidStorageAppId(_))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn storage_creates_directories_and_atomically_replaces_files() {
    let root = temp_root("write");
    let user_root = root.join("user");
    let manager = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::UserData, user_root.clone())],
    )
    .unwrap();
    let directory = manager
        .create_dir(StorageRole::UserData, "saves/slot-1")
        .unwrap();
    assert_eq!(directory, user_root.join("saves").join("slot-1"));

    let first = manager
        .atomic_write(StorageRole::UserData, "saves/slot-1/game.bin", b"first")
        .unwrap();
    assert_eq!(
        first,
        user_root.join("saves").join("slot-1").join("game.bin")
    );
    assert_eq!(
        manager
            .read(StorageRole::UserData, "saves/slot-1/game.bin")
            .unwrap(),
        b"first"
    );

    let second = manager
        .atomic_write(
            StorageRole::UserData,
            "saves/slot-1/game.bin",
            b"second-version",
        )
        .unwrap();
    assert_eq!(second, first);
    assert_eq!(
        manager
            .read(StorageRole::UserData, "saves/slot-1/game.bin")
            .unwrap(),
        b"second-version"
    );
    let leftovers: Vec<_> = fs::read_dir(directory.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    assert!(matches!(
        manager.atomic_write(StorageRole::UserData, "", b"x"),
        Err(PlatformError::InvalidStoragePath(_))
    ));
    assert!(
        manager
            .read_optional(StorageRole::UserData, "missing.bin")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        manager
            .read_optional(StorageRole::UserData, "saves/slot-1/game.bin")
            .unwrap()
            .as_deref(),
        Some(b"second-version".as_slice())
    );
    assert!(matches!(
        manager.read(StorageRole::UserData, "missing.bin"),
        Err(PlatformError::StorageIo {
            operation: "read",
            ..
        })
    ));

    let readonly = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::Install, root.join("install"))],
    )
    .unwrap();
    assert!(matches!(
        readonly.atomic_write(StorageRole::Install, "x.txt", b"x"),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    assert!(matches!(
        readonly.create_dir(StorageRole::Install, "dir"),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn storage_lists_metadata_renames_and_deletes_files() {
    let root = temp_root("tree");
    let user_root = root.join("user");
    let manager = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::UserData, user_root.clone())],
    )
    .unwrap();
    manager
        .atomic_write(StorageRole::UserData, "b.txt", b"bravo")
        .unwrap();
    manager
        .atomic_write(StorageRole::UserData, "a/first.txt", b"alpha")
        .unwrap();
    manager
        .create_dir(StorageRole::UserData, "c-empty")
        .unwrap();

    assert!(
        manager
            .exists(StorageRole::UserData, "a/first.txt")
            .unwrap()
    );
    assert!(!manager.exists(StorageRole::UserData, "missing").unwrap());
    let metadata = manager
        .metadata(StorageRole::UserData, "a/first.txt")
        .unwrap();
    assert_eq!(metadata.len, 5);
    assert!(metadata.is_file);
    assert!(!metadata.is_dir);
    assert!(!metadata.read_only);
    assert!(metadata.modified.is_some());
    let root_metadata = manager.metadata(StorageRole::UserData, ".").unwrap();
    assert!(root_metadata.is_dir);

    let entries = manager.list_dir(StorageRole::UserData, ".").unwrap();
    let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["a", "b.txt", "c-empty"]);
    assert!(entries[0].metadata.is_dir);
    assert_eq!(entries[1].metadata.len, 5);
    let nested = manager.list_dir(StorageRole::UserData, "a").unwrap();
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0].name, "first.txt");
    assert_eq!(nested[0].metadata.len, 5);

    let renamed = manager
        .rename(StorageRole::UserData, "b.txt", "a/second.txt")
        .unwrap();
    assert_eq!(renamed, user_root.join("a").join("second.txt"));
    assert!(!manager.exists(StorageRole::UserData, "b.txt").unwrap());
    assert_eq!(
        manager.read(StorageRole::UserData, "a/second.txt").unwrap(),
        b"bravo"
    );
    assert!(matches!(
        manager.rename(StorageRole::UserData, "missing", "x"),
        Err(PlatformError::StorageIo {
            operation: "rename",
            kind: StorageIoKind::NotFound,
            ..
        })
    ));
    manager
        .remove_file(StorageRole::UserData, "a/first.txt")
        .unwrap();
    assert!(matches!(
        manager.remove_file(StorageRole::UserData, "a/first.txt"),
        Err(PlatformError::StorageIo {
            operation: "remove_file",
            kind: StorageIoKind::NotFound,
            ..
        })
    ));
    assert!(matches!(
        manager.remove_dir(StorageRole::UserData, "a"),
        Err(PlatformError::StorageIo {
            operation: "remove_dir",
            kind: StorageIoKind::DirectoryNotEmpty | StorageIoKind::Other,
            ..
        })
    ));
    manager
        .remove_dir(StorageRole::UserData, "c-empty")
        .unwrap();
    assert!(!manager.exists(StorageRole::UserData, "c-empty").unwrap());
    manager.remove_dir_all(StorageRole::UserData, "a").unwrap();
    assert!(!manager.exists(StorageRole::UserData, "a").unwrap());

    for relative in ["", ".", "../x", "/x"] {
        assert!(matches!(
            manager.remove_file(StorageRole::UserData, relative),
            Err(PlatformError::InvalidStoragePath(_))
        ));
        assert!(matches!(
            manager.remove_dir_all(StorageRole::UserData, relative),
            Err(PlatformError::InvalidStoragePath(_))
        ));
    }
    assert!(matches!(
        manager.list_dir(StorageRole::UserData, "missing"),
        Err(PlatformError::StorageIo {
            operation: "list_dir",
            kind: StorageIoKind::NotFound,
            ..
        })
    ));
    let readonly = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::Install, root.join("install"))],
    )
    .unwrap();
    assert!(matches!(
        readonly.remove_file(StorageRole::Install, "x"),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    assert!(matches!(
        readonly.remove_dir_all(StorageRole::Install, "x"),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    assert!(matches!(
        readonly.rename(StorageRole::Install, "x", "y"),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn storage_handles_open_seek_range_io_and_close() {
    let root = temp_root("handle");
    let user_root = root.join("user");
    let manager = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::UserData, user_root.clone())],
    )
    .unwrap();

    assert!(matches!(
        manager.open(
            StorageRole::UserData,
            "missing.bin",
            StorageOpenOptions::new().read(true)
        ),
        Err(PlatformError::StorageIo {
            operation: "open",
            kind: StorageIoKind::NotFound,
            ..
        })
    ));
    assert!(matches!(
        manager.open(StorageRole::UserData, "x.bin", StorageOpenOptions::new()),
        Err(PlatformError::StorageIo {
            operation: "open",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));
    assert!(matches!(
        manager.open(
            StorageRole::UserData,
            "x.bin",
            StorageOpenOptions::new().read(true).truncate(true)
        ),
        Err(PlatformError::StorageIo {
            operation: "open",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));

    let mut file = manager
        .open(
            StorageRole::UserData,
            "data/record.bin",
            StorageOpenOptions::new()
                .read(true)
                .write(true)
                .create(true),
        )
        .unwrap();
    assert_eq!(file.role(), StorageRole::UserData);
    assert!(!file.is_closed());
    file.write_all(b"abcdef").unwrap();
    file.flush().unwrap();
    file.sync_all().unwrap();
    assert_eq!(file.metadata().unwrap().len, 6);
    assert_eq!(file.seek(StorageSeekOrigin::Start, 2).unwrap(), 2);
    let mut streamed = [0u8; 3];
    assert_eq!(file.read(&mut streamed).unwrap(), 3);
    assert_eq!(&streamed, b"cde");
    assert_eq!(file.seek(StorageSeekOrigin::End, -1).unwrap(), 5);
    let mut last = [0u8; 1];
    assert_eq!(file.read(&mut last).unwrap(), 1);
    assert_eq!(&last, b"f");
    assert_eq!(file.write_at(1, b"XY").unwrap(), 2);
    let mut all = [0u8; 6];
    assert_eq!(file.read_at(0, &mut all).unwrap(), 6);
    assert_eq!(&all, b"aXYdef");
    assert_eq!(file.seek(StorageSeekOrigin::Current, 0).unwrap(), 6);
    file.close();
    assert!(file.is_closed());
    assert!(matches!(
        file.read(&mut all),
        Err(PlatformError::StorageIo {
            operation: "file_read",
            kind: StorageIoKind::Closed,
            ..
        })
    ));
    assert!(matches!(
        file.metadata(),
        Err(PlatformError::StorageIo {
            operation: "metadata",
            kind: StorageIoKind::Closed,
            ..
        })
    ));
    assert_eq!(
        manager
            .read(StorageRole::UserData, "data/record.bin")
            .unwrap(),
        b"aXYdef"
    );

    assert!(matches!(
        manager.open(
            StorageRole::UserData,
            "data/record.bin",
            StorageOpenOptions::new().write(true).create_new(true)
        ),
        Err(PlatformError::StorageIo {
            operation: "open",
            kind: StorageIoKind::AlreadyExists,
            ..
        })
    ));
    let mut append = manager
        .open(
            StorageRole::UserData,
            "data/record.bin",
            StorageOpenOptions::new().append(true).create(true),
        )
        .unwrap();
    append.write_all(b"!").unwrap();
    append.close();
    assert_eq!(
        manager
            .read(StorageRole::UserData, "data/record.bin")
            .unwrap(),
        b"aXYdef!"
    );
    let mut truncated = manager
        .open(
            StorageRole::UserData,
            "data/record.bin",
            StorageOpenOptions::new().write(true).truncate(true),
        )
        .unwrap();
    assert_eq!(truncated.metadata().unwrap().len, 0);
    truncated.close();

    let install_root = root.join("install");
    fs::create_dir_all(&install_root).unwrap();
    fs::write(install_root.join("asset.bin"), b"asset").unwrap();
    let readonly =
        StorageManager::with_roots("Resonate.Tests", [(StorageRole::Install, install_root)])
            .unwrap();
    let mut asset = readonly
        .open(
            StorageRole::Install,
            "asset.bin",
            StorageOpenOptions::new().read(true),
        )
        .unwrap();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 5];
    loop {
        let read = asset.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    assert_eq!(buffer, b"asset");
    assert!(matches!(
        readonly.open(
            StorageRole::Install,
            "asset.bin",
            StorageOpenOptions::new().write(true)
        ),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    assert!(matches!(
        readonly.open(
            StorageRole::Install,
            "new.bin",
            StorageOpenOptions::new().write(true).create(true)
        ),
        Err(PlatformError::StorageReadOnly(StorageRole::Install))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn storage_queries_available_space() {
    let root = temp_root("space");
    let manager =
        StorageManager::with_roots("Resonate.Tests", [(StorageRole::Cache, root.clone())]).unwrap();
    let space = manager.available_space(StorageRole::Cache).unwrap();
    assert!(space.total_bytes > 0);
    assert!(space.available_bytes <= space.total_bytes);
    assert!(space.free_bytes <= space.total_bytes);

    let host = StorageManager::new("Resonate.Engine.Tests").unwrap();
    let install = host.location(StorageRole::Install).unwrap();
    assert!(install.is_available());
    assert!(matches!(
        host.available_space(StorageRole::External),
        Err(PlatformError::StorageRoleUnavailable(StorageRole::External))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn storage_maps_read_only_files_with_bounds_checked_slices() {
    let root = temp_root("map");
    let user_root = root.join("user");
    let manager = StorageManager::with_roots(
        "Resonate.Tests",
        [(StorageRole::UserData, user_root.clone())],
    )
    .unwrap();
    let pattern: Vec<u8> = (0..256u16).map(|value| (value % 251) as u8).collect();
    manager
        .atomic_write(StorageRole::UserData, "mapped/data.bin", &pattern)
        .unwrap();
    manager
        .atomic_write(StorageRole::UserData, "mapped/empty.bin", b"")
        .unwrap();

    let mapped = manager
        .map_file_read_only(StorageRole::UserData, "mapped/data.bin")
        .unwrap();
    assert_eq!(mapped.role(), StorageRole::UserData);
    assert_eq!(mapped.len(), pattern.len());
    assert!(!mapped.is_empty());
    assert_eq!(mapped.bytes(), pattern.as_slice());
    assert_eq!(mapped.as_ref(), pattern.as_slice());
    assert_eq!(mapped.slice(16, 32).unwrap(), &pattern[16..48]);
    assert_eq!(mapped.slice(0, 0).unwrap(), b"");
    assert!(matches!(
        mapped.slice(250, 16),
        Err(PlatformError::StorageIo {
            operation: "map",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));
    assert!(matches!(
        mapped.slice(usize::MAX, 1),
        Err(PlatformError::StorageIo {
            operation: "map",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));

    let empty = manager
        .map_file_read_only(StorageRole::UserData, "mapped/empty.bin")
        .unwrap();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert_eq!(empty.bytes(), b"");
    assert_eq!(empty.slice(0, 0).unwrap(), b"");
    assert!(matches!(
        empty.slice(0, 1),
        Err(PlatformError::StorageIo {
            operation: "map",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));
    assert!(matches!(
        manager.map_file_read_only(StorageRole::UserData, "mapped/missing.bin"),
        Err(PlatformError::StorageIo {
            operation: "map",
            kind: StorageIoKind::NotFound,
            ..
        })
    ));
    assert!(matches!(
        manager.map_file_read_only(StorageRole::UserData, "mapped"),
        Err(PlatformError::StorageIo {
            operation: "map",
            kind: StorageIoKind::InvalidInput,
            ..
        })
    ));

    fs::remove_dir_all(root).unwrap();
}
