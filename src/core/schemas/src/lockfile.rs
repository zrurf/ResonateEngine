//! `schemas.lock.json` reading, checking, and updating

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compile;
use crate::diagnostic::DiagnosticBag;
use crate::shape::{component_shape, node_shape, type_id_hex};
use crate::types::{CompiledModule, CompiledSchema, Migration};

/// Lockfile format version.
pub const LOCK_VERSION: u32 = 1;

/// Top-level lockfile model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockFile {
    pub lock_version: u32,
    pub modules: BTreeMap<String, LockModule>,
}

/// Locked module entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LockModule {
    pub types: BTreeMap<String, LockType>,
}

/// Locked versioned type (component or node).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockType {
    pub kind: String,
    pub type_id: String,
    pub migrations: Vec<LockMigration>,
    pub accepted_versions: BTreeMap<String, Value>,
}

/// Migration edge in lockfile form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LockMigration {
    pub from: u32,
    pub to: u32,
}

impl LockFile {
    /// Empty lockfile with the current format version.
    pub fn empty() -> Self {
        Self {
            lock_version: LOCK_VERSION,
            modules: BTreeMap::new(),
        }
    }
}

/// Default lockfile path inside a schema directory.
pub fn lock_path_for_dir(dir: &Path) -> PathBuf {
    dir.join("schemas.lock.json")
}

/// Parse lockfile text; records a diagnostic on malformed JSON or unsupported version.
pub fn parse_lock(file_name: &str, text: &str, diags: &mut DiagnosticBag) -> Option<LockFile> {
    let lock: LockFile = match serde_json::from_str(text) {
        Ok(lock) => lock,
        Err(error) => {
            let line = error.line().max(1) as u32;
            let column = error.column().max(1) as u32;
            diags.error(
                file_name,
                line,
                column,
                "lock.parse",
                format!("invalid lockfile JSON: {error}"),
            );
            return None;
        }
    };
    if lock.lock_version != LOCK_VERSION {
        diags.error(
            file_name,
            1,
            1,
            "lock.version",
            format!(
                "unsupported lockfile version {} (expected {})",
                lock.lock_version, LOCK_VERSION
            ),
        );
        return None;
    }
    Some(lock)
}

/// Read a lockfile from disk if it exists; missing files return `None` without error.
pub fn load_lock(path: &Path, display_name: &str, diags: &mut DiagnosticBag) -> Option<LockFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            diags.error(
                display_name,
                1,
                1,
                "lock.io",
                format!("failed to read lockfile: {error}"),
            );
            return None;
        }
    };
    parse_lock(display_name, &text, diags)
}

/// Serialize and write a lockfile deterministically.
pub fn write_lock(path: &Path, lock: &LockFile) -> std::io::Result<()> {
    let text = serialize_lock(lock);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

/// Canonical pretty JSON text of a lockfile.
pub fn serialize_lock(lock: &LockFile) -> String {
    let mut text = serde_json::to_string_pretty(lock).expect("lockfile serializes");
    text.push('\n');
    text
}

fn migrations_to_lock(migrations: &[Migration]) -> Vec<LockMigration> {
    migrations
        .iter()
        .map(|m| LockMigration {
            from: m.from,
            to: m.to,
        })
        .collect()
}

fn migrations_from_lock(migrations: &[LockMigration]) -> Vec<Migration> {
    migrations
        .iter()
        .map(|m| Migration {
            from: m.from,
            to: m.to,
        })
        .collect()
}

fn normalize_lock_migrations(migrations: &[LockMigration]) -> Vec<LockMigration> {
    let mut sorted = migrations.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted
}

struct CurrentType<'a> {
    kind: &'static str,
    type_id: String,
    version: u32,
    shape: Value,
    migrations: Vec<Migration>,
    file: &'a str,
    line: u32,
    column: u32,
}

fn collect_current_types<'a>(
    modules: &[&'a CompiledModule],
) -> BTreeMap<String, BTreeMap<String, CurrentType<'a>>> {
    let mut out = BTreeMap::new();
    for module in modules {
        let mut types = BTreeMap::new();
        for component in &module.components {
            types.insert(
                component.qualified_name.clone(),
                CurrentType {
                    kind: "component",
                    type_id: type_id_hex(component.type_id),
                    version: component.version,
                    shape: component_shape(component),
                    migrations: component.migrations.clone(),
                    file: &module.file,
                    line: 1,
                    column: 1,
                },
            );
        }
        for node in &module.nodes {
            types.insert(
                node.qualified_name.clone(),
                CurrentType {
                    kind: "node",
                    type_id: type_id_hex(node.type_id),
                    version: node.version,
                    shape: node_shape(node),
                    migrations: node.migrations.clone(),
                    file: &module.file,
                    line: 1,
                    column: 1,
                },
            );
        }
        out.insert(module.name.clone(), types);
    }
    out
}

fn find_source_pos(modules: &[&CompiledModule], qualified: &str) -> (String, u32, u32) {
    for module in modules {
        for component in &module.components {
            if component.qualified_name == qualified {
                return (module.file.clone(), 1, 1);
            }
        }
        for node in &module.nodes {
            if node.qualified_name == qualified {
                return (module.file.clone(), 1, 1);
            }
        }
    }
    (String::new(), 1, 1)
}

/// Check a lockfile against compiled modules (strict: requires exact type/module set).
pub fn check_lock(
    modules: &[&CompiledModule],
    lock: &LockFile,
    lock_file: &str,
    diags: &mut DiagnosticBag,
) {
    if lock.lock_version != LOCK_VERSION {
        diags.error(
            lock_file,
            1,
            1,
            "lock.version",
            format!(
                "unsupported lockfile version {} (expected {})",
                lock.lock_version, LOCK_VERSION
            ),
        );
        return;
    }
    let current = collect_current_types(modules);
    let module_names: BTreeSet<&str> = current.keys().map(String::as_str).collect();
    for module_name in lock.modules.keys() {
        if !module_names.contains(module_name.as_str()) {
            diags.error(
                lock_file,
                1,
                1,
                "lock.module-missing",
                format!(
                    "lockfile contains module '{module_name}' that is not in the schema set; run schemac lock"
                ),
            );
        }
    }
    for (module_name, types) in &current {
        let Some(lock_module) = lock.modules.get(module_name) else {
            diags.error(
                lock_file,
                1,
                1,
                "lock.module-missing",
                format!("module '{module_name}' is missing from lockfile; run schemac lock"),
            );
            continue;
        };
        for locked_name in lock_module.types.keys() {
            if !types.contains_key(locked_name) {
                diags.error(
                    lock_file,
                    1,
                    1,
                    "lock.type-missing",
                    format!(
                        "lockfile contains type '{locked_name}' that is not declared; run schemac lock"
                    ),
                );
            }
        }
        for (qualified, current_ty) in types {
            let (schema_file, line, column) = if current_ty.file.is_empty() {
                find_source_pos(modules, qualified)
            } else {
                (
                    current_ty.file.to_string(),
                    current_ty.line,
                    current_ty.column,
                )
            };
            let Some(lock_ty) = lock_module.types.get(qualified) else {
                diags.error(
                    &schema_file,
                    line,
                    column,
                    "lock.type-missing",
                    format!("type '{qualified}' is missing from lockfile; run schemac lock"),
                );
                continue;
            };
            if lock_ty.kind != current_ty.kind {
                diags.error(
                    &schema_file,
                    line,
                    column,
                    "lock.kind-mismatch",
                    format!(
                        "type '{qualified}' changed kind from '{}' to '{}'; run schemac lock",
                        lock_ty.kind, current_ty.kind
                    ),
                );
            }
            if lock_ty.type_id != current_ty.type_id {
                diags.error(
                    &schema_file,
                    line,
                    column,
                    "lock.id-mismatch",
                    format!(
                        "type '{qualified}' type id changed from '{}' to '{}'; run schemac lock",
                        lock_ty.type_id, current_ty.type_id
                    ),
                );
            }
            let mut max_accepted: u32 = 0;
            let mut invalid_key = false;
            for key in lock_ty.accepted_versions.keys() {
                match key.parse::<u32>() {
                    Ok(version) if version >= 1 => {
                        max_accepted = max_accepted.max(version);
                    }
                    _ => {
                        invalid_key = true;
                        diags.error(
                            lock_file,
                            1,
                            1,
                            "lock.invalid-version",
                            format!("type '{qualified}' has invalid accepted version key '{key}'"),
                        );
                    }
                }
            }
            if invalid_key {
                continue;
            }
            if max_accepted > current_ty.version {
                diags.error(
                    &schema_file,
                    line,
                    column,
                    "lock.version-rollback",
                    format!(
                        "type '{qualified}' version rollback: lockfile accepts version {max_accepted} but declaration is version {}",
                        current_ty.version
                    ),
                );
            }
            let version_key = current_ty.version.to_string();
            match lock_ty.accepted_versions.get(&version_key) {
                Some(locked_shape) => {
                    if locked_shape != &current_ty.shape {
                        diags.error(
                            &schema_file,
                            line,
                            column,
                            "lock.shape-mismatch",
                            format!(
                                "shape of '{qualified}' version {} differs from lockfile; bump the version and add a migration, or restore the shape",
                                current_ty.version
                            ),
                        );
                    }
                }
                None => {
                    if max_accepted <= current_ty.version {
                        diags.error(
                            &schema_file,
                            line,
                            column,
                            "lock.version-missing",
                            format!(
                                "type '{qualified}' version {} is missing from lockfile; run schemac lock",
                                current_ty.version
                            ),
                        );
                    }
                }
            }
            let current_migrations = migrations_to_lock(&current_ty.migrations);
            if normalize_lock_migrations(&lock_ty.migrations) != current_migrations {
                diags.error(
                    &schema_file,
                    line,
                    column,
                    "lock.migrations-mismatch",
                    format!(
                        "migration declarations for '{qualified}' differ from lockfile; run schemac lock"
                    ),
                );
            }
        }
    }
}

/// Update a lockfile explicitly: add new modules/types/versions, drop removed ones,
/// and reject same-version shape changes and version rollbacks.
pub fn update_lock(
    modules: &[&CompiledModule],
    previous: Option<&LockFile>,
    lock_file: &str,
    diags: &mut DiagnosticBag,
) -> LockFile {
    let mut output = LockFile::empty();
    let current = collect_current_types(modules);
    for (module_name, types) in &current {
        let mut locked_types = BTreeMap::new();
        for (qualified, current_ty) in types {
            let schema_file = if current_ty.file.is_empty() {
                find_source_pos(modules, qualified).0
            } else {
                current_ty.file.to_string()
            };
            let previous_type = previous
                .and_then(|lock| lock.modules.get(module_name))
                .and_then(|module| module.types.get(qualified));
            let mut accepted_versions: BTreeMap<String, Value> = BTreeMap::new();
            match previous_type {
                None => {
                    if current_ty.version != 1 {
                        diags.error(
                            &schema_file,
                            current_ty.line,
                            current_ty.column,
                            "lock.new-type-version",
                            format!(
                                "new type '{qualified}' must start at version 1 (found version {})",
                                current_ty.version
                            ),
                        );
                    }
                    if current_ty.version == 1 {
                        accepted_versions.insert("1".to_string(), current_ty.shape.clone());
                    }
                }
                Some(prev) => {
                    if prev.kind != current_ty.kind {
                        diags.error(
                            &schema_file,
                            current_ty.line,
                            current_ty.column,
                            "lock.kind-mismatch",
                            format!(
                                "type '{qualified}' changed kind from '{}' to '{}'",
                                prev.kind, current_ty.kind
                            ),
                        );
                    }
                    if prev.type_id != current_ty.type_id {
                        diags.error(
                            &schema_file,
                            current_ty.line,
                            current_ty.column,
                            "lock.id-mismatch",
                            format!(
                                "type '{qualified}' type id changed from '{}' to '{}'",
                                prev.type_id, current_ty.type_id
                            ),
                        );
                    }
                    let mut parsed_versions: BTreeMap<u32, &Value> = BTreeMap::new();
                    for (key, shape) in &prev.accepted_versions {
                        match key.parse::<u32>() {
                            Ok(version) if version >= 1 => {
                                parsed_versions.insert(version, shape);
                            }
                            _ => diags.error(
                                lock_file,
                                1,
                                1,
                                "lock.invalid-version",
                                format!(
                                    "type '{qualified}' has invalid accepted version key '{key}'"
                                ),
                            ),
                        }
                    }
                    let max_accepted = parsed_versions.keys().next_back().copied().unwrap_or(0);
                    if max_accepted > current_ty.version {
                        diags.error(
                            &schema_file,
                            current_ty.line,
                            current_ty.column,
                            "lock.version-rollback",
                            format!(
                                "type '{qualified}' version rollback: lockfile accepts version {max_accepted} but declaration is version {}",
                                current_ty.version
                            ),
                        );
                    }
                    for (version, shape) in &parsed_versions {
                        if *version <= current_ty.version {
                            accepted_versions.insert(version.to_string(), (*shape).clone());
                        }
                    }
                    match parsed_versions.get(&current_ty.version) {
                        Some(existing_shape) => {
                            if *existing_shape != &current_ty.shape {
                                diags.error(
                                    &schema_file,
                                    current_ty.line,
                                    current_ty.column,
                                    "lock.shape-mismatch",
                                    format!(
                                        "shape of '{qualified}' version {} differs from lockfile; bump the version and add a migration",
                                        current_ty.version
                                    ),
                                );
                            }
                        }
                        None => {
                            if max_accepted < current_ty.version {
                                accepted_versions.insert(
                                    current_ty.version.to_string(),
                                    current_ty.shape.clone(),
                                );
                                let old_versions: Vec<u32> =
                                    parsed_versions.keys().copied().collect();
                                compile::validate_migration_chain(
                                    &old_versions,
                                    current_ty.version,
                                    &current_ty.migrations,
                                    &schema_file,
                                    crate::xml::Pos {
                                        line: current_ty.line,
                                        column: current_ty.column,
                                    },
                                    diags,
                                );
                            }
                        }
                    }
                    let old_migrations = migrations_from_lock(&prev.migrations);
                    compile::check_old_migrations_retained(
                        &old_migrations,
                        &current_ty.migrations,
                        &schema_file,
                        crate::xml::Pos {
                            line: current_ty.line,
                            column: current_ty.column,
                        },
                        diags,
                    );
                }
            }
            locked_types.insert(
                qualified.clone(),
                LockType {
                    kind: current_ty.kind.to_string(),
                    type_id: current_ty.type_id.clone(),
                    migrations: migrations_to_lock(&current_ty.migrations),
                    accepted_versions,
                },
            );
        }
        output.modules.insert(
            module_name.clone(),
            LockModule {
                types: locked_types,
            },
        );
    }
    output
}

/// Check a compiled schema against lockfile texts keyed by directory path.
pub fn check_schema_locks(
    schema: &CompiledSchema,
    lock_texts: &BTreeMap<PathBuf, String>,
    diags: &mut DiagnosticBag,
) {
    let mut by_dir: BTreeMap<PathBuf, Vec<&CompiledModule>> = BTreeMap::new();
    for module in schema.modules.values() {
        let dir = Path::new(&module.file)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        by_dir.entry(dir).or_default().push(module);
    }
    for (dir, modules) in by_dir {
        let path = lock_path_for_dir(&dir);
        let display = path.to_string_lossy().to_string();
        let Some(text) = lock_texts.get(&path) else {
            diags.error(
                &display,
                1,
                1,
                "lock.missing",
                "schemas.lock.json is missing; run schemac lock",
            );
            continue;
        };
        let Some(lock) = parse_lock(&display, text, diags) else {
            continue;
        };
        check_lock(&modules, &lock, &display, diags);
    }
}
