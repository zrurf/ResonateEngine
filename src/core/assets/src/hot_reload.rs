//! Source asset change detection and cook-triggered catalog reloading.
//!
//! [`SourceTracker`] polls configured file roots without third-party
//! dependencies and compares file size, modification time and content hash to
//! produce [`SourceChangeBatch`] values. [`ManifestIndex`] maps changed source
//! files to the asset manifests and jobs that reference them, and
//! [`BuilderCookConfig`] builds the Builder CLI invocation for a [`CookPlan`].
//! [`HotReloadSession`] ties the pieces together: poll, cook, then atomically
//! replace the affected mounted catalogs through [`crate::AssetService`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use crate::{
    AssetCache, AssetError, AssetService, CatalogFile, CatalogRevision, ContentHash, MountId,
};

/// File size, modification time and content hash recorded by [`SourceTracker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFingerprint {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub hash: ContentHash,
}

/// Batch of source files added, modified or removed between two polls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceChangeBatch {
    /// Paths sorted ascending.
    pub added: Vec<PathBuf>,
    /// Paths sorted ascending.
    pub modified: Vec<PathBuf>,
    /// Paths sorted ascending.
    pub removed: Vec<PathBuf>,
}

impl SourceChangeBatch {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }

    pub fn len(&self) -> usize {
        self.added.len() + self.modified.len() + self.removed.len()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.added.iter().any(|entry| entry == path)
            || self.modified.iter().any(|entry| entry == path)
            || self.removed.iter().any(|entry| entry == path)
    }
}

/// Polling source file tracker backed by metadata fast-path and content hashes.
#[derive(Debug)]
pub struct SourceTracker {
    roots: Vec<PathBuf>,
    snapshots: BTreeMap<PathBuf, SourceFingerprint>,
}

impl SourceTracker {
    /// Create a tracker over files under `roots` (files or directories).
    pub fn new(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            roots: roots
                .into_iter()
                .map(|root| normalize_path(&root))
                .collect(),
            snapshots: BTreeMap::new(),
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }

    /// Record the current files as baseline without producing change events.
    pub fn prime(&mut self) -> Result<(), AssetError> {
        let mut files = BTreeSet::new();
        for root in &self.roots {
            collect_files(root, &mut files)?;
        }
        let mut snapshots = BTreeMap::new();
        for path in files {
            if let Some(fingerprint) = fingerprint_file(&path)? {
                snapshots.insert(path, fingerprint);
            }
        }
        self.snapshots = snapshots;
        Ok(())
    }

    /// Scan the roots and return files added, content-modified or removed
    /// since the previous `prime`/`poll` call.
    pub fn poll(&mut self) -> Result<SourceChangeBatch, AssetError> {
        let mut batch = SourceChangeBatch::default();
        let mut current_paths = BTreeSet::new();
        for root in &self.roots {
            collect_files(root, &mut current_paths)?;
        }
        let mut next_snapshots = BTreeMap::new();
        for path in &current_paths {
            if let Some(previous) = self.snapshots.get(path) {
                if metadata_matches(path, previous)? {
                    next_snapshots.insert(path.clone(), previous.clone());
                    continue;
                }
                let Some(fingerprint) = fingerprint_file(path)? else {
                    continue;
                };
                if fingerprint.hash != previous.hash {
                    batch.modified.push(path.clone());
                }
                next_snapshots.insert(path.clone(), fingerprint);
            } else {
                let Some(fingerprint) = fingerprint_file(path)? else {
                    continue;
                };
                batch.added.push(path.clone());
                next_snapshots.insert(path.clone(), fingerprint);
            }
        }
        for path in self.snapshots.keys() {
            if !next_snapshots.contains_key(path) {
                batch.removed.push(path.clone());
            }
        }
        self.snapshots = next_snapshots;
        Ok(batch)
    }
}

/// One job entry of an `.assets.json` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestJob {
    pub id: String,
    pub kind: String,
    /// Source file normalized against the project root, when the job has one.
    pub source: Option<PathBuf>,
}

/// Parsed asset manifest and its derived catalog file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetManifestInfo {
    pub path: PathBuf,
    pub catalog: String,
    pub jobs: Vec<ManifestJob>,
}

/// Set of manifests discovered under `assets/**/*.assets.json`.
#[derive(Debug, Clone, Default)]
pub struct ManifestIndex {
    manifests: Vec<AssetManifestInfo>,
}

impl ManifestIndex {
    /// Discover and parse every `assets/**/*.assets.json` manifest.
    pub fn discover(project_root: impl AsRef<Path>) -> Result<Self, AssetError> {
        let root = normalize_path(project_root.as_ref());
        let mut files = BTreeSet::new();
        collect_files(&root.join("assets"), &mut files)?;
        let mut manifests = Vec::new();
        for path in files {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".assets.json"))
            {
                manifests.push(load_asset_manifest(&path, &root)?);
            }
        }
        Ok(Self { manifests })
    }

    pub fn from_manifests(manifests: Vec<AssetManifestInfo>) -> Self {
        Self { manifests }
    }

    pub fn manifests(&self) -> &[AssetManifestInfo] {
        &self.manifests
    }

    pub fn manifest_for_catalog(&self, catalog: &str) -> Option<&AssetManifestInfo> {
        self.manifests
            .iter()
            .find(|manifest| manifest.catalog == catalog)
    }

    /// Map a source change batch to affected manifests, catalogs and jobs.
    ///
    /// A changed source file marks every job referencing it; a changed
    /// manifest file marks every job in that manifest. Changed files not
    /// referenced by any manifest job or manifest file are reported in
    /// `unmatched_sources`.
    pub fn plan(&self, changes: &SourceChangeBatch) -> CookPlan {
        let mut changed = BTreeSet::new();
        changed.extend(changes.added.iter().cloned());
        changed.extend(changes.modified.iter().cloned());
        changed.extend(changes.removed.iter().cloned());
        let mut plan = CookPlan::default();
        let mut matched = BTreeSet::new();
        for manifest in &self.manifests {
            let manifest_changed = changed.contains(&manifest.path);
            if manifest_changed {
                matched.insert(manifest.path.clone());
            }
            let mut affected_jobs = Vec::new();
            for job in &manifest.jobs {
                let Some(source) = &job.source else {
                    continue;
                };
                if changed.contains(source) {
                    matched.insert(source.clone());
                    affected_jobs.push(job.id.clone());
                }
            }
            if manifest_changed {
                plan.manifests.push(manifest.path.clone());
                plan.catalogs.push(manifest.catalog.clone());
                plan.jobs
                    .extend(manifest.jobs.iter().map(|job| job.id.clone()));
            } else if !affected_jobs.is_empty() {
                plan.manifests.push(manifest.path.clone());
                plan.catalogs.push(manifest.catalog.clone());
                plan.jobs.extend(affected_jobs);
            }
        }
        for path in changed {
            if !matched.contains(&path) {
                plan.unmatched_sources.push(path);
            }
        }
        plan
    }
}

/// Cook work derived from one source change batch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookPlan {
    /// Affected manifest files, sorted in discovery order.
    pub manifests: Vec<PathBuf>,
    /// Catalog file names derived from the affected manifests.
    pub catalogs: Vec<String>,
    /// Affected job ids; contains all jobs of a manifest when the manifest itself changed.
    pub jobs: Vec<String>,
    /// Changed files not referenced by any manifest or job.
    pub unmatched_sources: Vec<PathBuf>,
}

impl CookPlan {
    pub fn is_empty(&self) -> bool {
        self.manifests.is_empty()
    }
}

/// Load and validate one `.assets.json` manifest.
pub fn load_asset_manifest(
    manifest_path: impl AsRef<Path>,
    project_root: impl AsRef<Path>,
) -> Result<AssetManifestInfo, AssetError> {
    let path = normalize_path(manifest_path.as_ref());
    let root = normalize_path(project_root.as_ref());
    let text = std::fs::read_to_string(&path).map_err(|error| io_error(&path, &error))?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| AssetError::InvalidManifest(format!("{}: {error}", path.display())))?;
    let schema = json
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if schema != 1 {
        return Err(AssetError::InvalidManifest(format!(
            "{}: unsupported schema {schema}",
            path.display()
        )));
    }
    let jobs_json = json
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            AssetError::InvalidManifest(format!("{}: missing jobs array", path.display()))
        })?;
    let mut jobs = Vec::with_capacity(jobs_json.len());
    for job in jobs_json {
        let id = job
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                AssetError::InvalidManifest(format!(
                    "{}: job entry is missing a non-empty 'id'",
                    path.display()
                ))
            })?;
        let kind = job
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let source = job
            .get("source")
            .and_then(serde_json::Value::as_str)
            .filter(|source| !source.trim().is_empty())
            .map(|source| normalize_path(&root.join(source)));
        jobs.push(ManifestJob {
            id: id.to_string(),
            kind,
            source,
        });
    }
    Ok(AssetManifestInfo {
        catalog: catalog_name_for_manifest(&path),
        path,
        jobs,
    })
}

/// Builder CLI command configuration for recooking a [`CookPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuilderCookConfig {
    pub project_root: PathBuf,
    pub builder_project: PathBuf,
    pub program: String,
    pub content_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub worker: Option<PathBuf>,
    pub no_cache: bool,
}

impl BuilderCookConfig {
    pub fn new(project_root: impl AsRef<Path>) -> Self {
        let project_root = normalize_path(project_root.as_ref());
        Self {
            builder_project: normalize_path(&project_root.join("src/tools/builder")),
            project_root,
            program: "dotnet".to_string(),
            content_dir: None,
            cache_dir: None,
            worker: None,
            no_cache: false,
        }
    }

    pub fn with_program(mut self, program: impl Into<String>) -> Self {
        self.program = program.into();
        self
    }

    pub fn with_builder_project(mut self, path: impl AsRef<Path>) -> Self {
        self.builder_project = normalize_path(path.as_ref());
        self
    }

    pub fn with_content_dir(mut self, path: impl AsRef<Path>) -> Self {
        self.content_dir = Some(normalize_path(path.as_ref()));
        self
    }

    pub fn with_cache_dir(mut self, path: impl AsRef<Path>) -> Self {
        self.cache_dir = Some(normalize_path(path.as_ref()));
        self
    }

    pub fn with_worker(mut self, path: impl AsRef<Path>) -> Self {
        self.worker = Some(normalize_path(path.as_ref()));
        self
    }

    pub fn with_no_cache(mut self, no_cache: bool) -> Self {
        self.no_cache = no_cache;
        self
    }

    /// Build the `dotnet run ... assets cook-all` invocation for `plan`.
    pub fn command(&self, plan: &CookPlan) -> CookInvocation {
        let mut args = vec![
            "run".to_string(),
            "--project".to_string(),
            self.builder_project.display().to_string(),
            "--".to_string(),
            "assets".to_string(),
            "cook-all".to_string(),
            "--project".to_string(),
            self.project_root.display().to_string(),
        ];
        for manifest in &plan.manifests {
            args.push("--manifest".to_string());
            args.push(manifest.display().to_string());
        }
        if let Some(content_dir) = &self.content_dir {
            args.push("--content-dir".to_string());
            args.push(content_dir.display().to_string());
        }
        if let Some(cache_dir) = &self.cache_dir {
            args.push("--cache-dir".to_string());
            args.push(cache_dir.display().to_string());
        }
        if let Some(worker) = &self.worker {
            args.push("--worker".to_string());
            args.push(worker.display().to_string());
        }
        if self.no_cache {
            args.push("--no-cache".to_string());
        }
        CookInvocation {
            program: self.program.clone(),
            args,
            working_dir: Some(self.project_root.clone()),
        }
    }
}

/// Prepared external command for one cook run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookInvocation {
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: Option<PathBuf>,
}

/// Captured stdout/stderr of a successful cook command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookOutput {
    pub stdout: String,
    pub stderr: String,
}

impl CookInvocation {
    /// Execute the invocation, returning an error when spawning fails or the
    /// process exits unsuccessfully.
    pub fn run(&self) -> Result<CookOutput, AssetError> {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        if let Some(working_dir) = &self.working_dir {
            command.current_dir(working_dir);
        }
        let output = command.output().map_err(|error| AssetError::Io {
            path: self.program.clone(),
            message: error.to_string(),
        })?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() {
            return Err(AssetError::CookFailed(format!(
                "{} exited with status {:?}: {}",
                self.program,
                output.status.code(),
                stderr.trim()
            )));
        }
        Ok(CookOutput { stdout, stderr })
    }
}

/// Catalog loaded after one hot-reload cook step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogReload {
    pub catalog: String,
    pub path: PathBuf,
    pub revision: CatalogRevision,
}

/// Result of one successful hot-reload step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotReloadStep {
    pub plan: CookPlan,
    pub invocation: CookInvocation,
    pub output: CookOutput,
    pub reloads: Vec<CatalogReload>,
}

/// End-to-end polling/cook/catalog-reload session.
#[derive(Debug)]
pub struct HotReloadSession {
    watcher: SourceTracker,
    manifests: ManifestIndex,
    cook: BuilderCookConfig,
    content_dir: PathBuf,
    mounts: BTreeMap<String, MountId>,
    pending: Option<CookPlan>,
}

impl HotReloadSession {
    /// Create a session for `project_root`.
    ///
    /// Relative `watch_roots` resolve against `project_root`; `mounts` maps
    /// derived catalog file names (such as `engine.rscat`) to mounted stores.
    pub fn new(
        project_root: impl AsRef<Path>,
        content_dir: impl AsRef<Path>,
        mounts: impl IntoIterator<Item = (String, MountId)>,
        watch_roots: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, AssetError> {
        let project_root = normalize_path(project_root.as_ref());
        let content_dir = normalize_path(content_dir.as_ref());
        let manifests = ManifestIndex::discover(&project_root)?;
        let roots: Vec<PathBuf> = watch_roots
            .into_iter()
            .map(|root| resolve_under(&project_root, &root))
            .collect();
        let mut cook = BuilderCookConfig::new(&project_root);
        cook.content_dir = Some(content_dir.clone());
        Ok(Self {
            watcher: SourceTracker::new(roots),
            manifests,
            cook,
            content_dir,
            mounts: mounts.into_iter().collect(),
            pending: None,
        })
    }

    pub fn manifests(&self) -> &ManifestIndex {
        &self.manifests
    }

    pub fn cook_config(&self) -> &BuilderCookConfig {
        &self.cook
    }

    pub fn cook_config_mut(&mut self) -> &mut BuilderCookConfig {
        &mut self.cook
    }

    /// Establish the source baseline without emitting cook requests.
    pub fn prime(&mut self) -> Result<(), AssetError> {
        self.watcher.prime()
    }

    fn next_plan(&mut self) -> Result<Option<CookPlan>, AssetError> {
        if let Some(plan) = self.pending.take() {
            return Ok(Some(plan));
        }
        let batch = self.watcher.poll()?;
        if batch.is_empty() {
            return Ok(None);
        }
        let plan = self.manifests.plan(&batch);
        if plan.is_empty() {
            return Ok(None);
        }
        Ok(Some(plan))
    }

    /// Poll once, run `cook`, and reload every affected mounted catalog.
    ///
    /// When `cook` returns an error, the plan stays pending and is retried on
    /// the next call without requiring another source-file change.
    pub fn step<F>(
        &mut self,
        service: &mut AssetService,
        cache: Option<&AssetCache>,
        cook: F,
    ) -> Result<Option<HotReloadStep>, AssetError>
    where
        F: FnOnce(&CookPlan, &CookInvocation) -> Result<CookOutput, AssetError>,
    {
        let Some(plan) = self.next_plan()? else {
            return Ok(None);
        };
        let invocation = self.cook.command(&plan);
        let output = match cook(&plan, &invocation) {
            Ok(output) => output,
            Err(error) => {
                self.pending = Some(plan);
                return Err(error);
            }
        };
        let mut reloads = Vec::new();
        for catalog in &plan.catalogs {
            let Some(&mount_id) = self.mounts.get(catalog) else {
                continue;
            };
            let path = self.content_dir.join(catalog);
            let catalog_file = CatalogFile::read_from_path(&path)?;
            let revision = match cache {
                Some(cache) => service.replace_catalog_pruning_cache(
                    mount_id,
                    catalog_file.to_catalog(),
                    cache,
                )?,
                None => service.replace_catalog(mount_id, catalog_file.to_catalog())?,
            };
            let Some(revision) = revision else {
                continue;
            };
            reloads.push(CatalogReload {
                catalog: catalog.clone(),
                path,
                revision,
            });
        }
        Ok(Some(HotReloadStep {
            plan,
            invocation,
            output,
            reloads,
        }))
    }

    /// Poll, execute the Builder command, and reload affected catalogs.
    pub fn step_with_process(
        &mut self,
        service: &mut AssetService,
        cache: Option<&AssetCache>,
    ) -> Result<Option<HotReloadStep>, AssetError> {
        self.step(service, cache, |_, invocation| invocation.run())
    }
}

fn catalog_name_for_manifest(path: &Path) -> String {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = file_name
        .strip_suffix(".assets.json")
        .or_else(|| file_name.strip_suffix(".json"))
        .unwrap_or(file_name);
    format!("{stem}.rscat")
}

fn io_error(path: &Path, error: &std::io::Error) -> AssetError {
    AssetError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

fn resolve_under(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&root.join(path))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn collect_files(root: &Path, out: &mut BTreeSet<PathBuf>) -> Result<(), AssetError> {
    let metadata = match std::fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(root, &error)),
    };
    if metadata.is_file() {
        out.insert(normalize_path(root));
        return Ok(());
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    let entries = std::fs::read_dir(root).map_err(|error| io_error(root, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error(root, &error))?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| io_error(&path, &error))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_files(&path, out)?;
        } else if file_type.is_file() {
            out.insert(normalize_path(&path));
        }
    }
    Ok(())
}

fn metadata_matches(path: &Path, previous: &SourceFingerprint) -> Result<bool, AssetError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(path, &error)),
    };
    Ok(metadata.len() == previous.len
        && previous.modified.is_some()
        && metadata.modified().ok() == previous.modified)
}

fn fingerprint_file(path: &Path) -> Result<Option<SourceFingerprint>, AssetError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, &error)),
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, &error)),
    };
    Ok(Some(SourceFingerprint {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        hash: ContentHash::hash(&bytes),
    }))
}
