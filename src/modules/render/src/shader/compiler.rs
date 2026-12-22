use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use thiserror::Error;

use super::artifact::{
    COOKED_SHADER_FORMAT_VERSION, CookedShader, ShaderArtifactError, ShaderStageKind, ShaderTarget,
};
use super::layout::{ShaderLayoutError, parse_slang_reflection, parse_workgroup_size};
use super::prelude::{CORE_PRELUDE_FILE_NAME, write_vulkan_core_prelude};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors from invoking `slangc` or validating its outputs.
#[derive(Debug, Error)]
pub enum ShaderCompileError {
    #[error("slangc executable not found: {0}")]
    SlangcNotFound(String),
    #[error("slangc failed (exit code {code:?}): {message}")]
    SlangcFailed { code: Option<i32>, message: String },
    #[error("shader compilation I/O error: {0}")]
    Io(String),
    #[error("invalid SPIR-V output: {0}")]
    SpvInvalid(String),
    #[error("Slang reflection error: {0}")]
    Reflection(String),
    #[error(transparent)]
    Layout(#[from] ShaderLayoutError),
    #[error(transparent)]
    Artifact(#[from] ShaderArtifactError),
}

/// Request for compiling one Slang entry point to a Vulkan SPIR-V artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlangCompileRequest {
    pub source: PathBuf,
    pub module: String,
    pub entry_point: String,
    pub stage: ShaderStageKind,
    pub include_dirs: Vec<PathBuf>,
}

impl SlangCompileRequest {
    pub fn new(
        source: impl Into<PathBuf>,
        module: impl Into<String>,
        entry_point: impl Into<String>,
        stage: ShaderStageKind,
    ) -> Self {
        Self {
            source: source.into(),
            module: module.into(),
            entry_point: entry_point.into(),
            stage,
            include_dirs: Vec::new(),
        }
    }

    pub fn with_include_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.include_dirs.push(directory.into());
        self
    }
}

/// Offline Slang compiler driver backed by the external `slangc` executable.
#[derive(Debug, Clone)]
pub struct SlangCompiler {
    path: PathBuf,
    version: String,
}

impl SlangCompiler {
    /// Discover `slangc` from `RESONATE_SLANGC`, `VULKAN_SDK`, or `PATH`.
    pub fn discover() -> Result<Self, ShaderCompileError> {
        if let Some(configured) = std::env::var_os("RESONATE_SLANGC")
            && !configured.is_empty()
        {
            return Self::with_path(PathBuf::from(configured));
        }
        if let Some(sdk) = std::env::var_os("VULKAN_SDK")
            && !sdk.is_empty()
        {
            let executable = if cfg!(windows) {
                "slangc.exe"
            } else {
                "slangc"
            };
            let candidate = PathBuf::from(sdk).join("Bin").join(executable);
            if candidate.is_file() {
                return Self::with_path(candidate);
            }
        }
        Self::with_path(PathBuf::from("slangc"))
    }

    /// Create a compiler driver for an explicit executable path and query its
    /// version.
    pub fn with_path(path: impl Into<PathBuf>) -> Result<Self, ShaderCompileError> {
        let path = path.into();
        let output = Command::new(&path).arg("-v").output().map_err(|error| {
            ShaderCompileError::SlangcNotFound(format!("{}: {error}", path.display()))
        })?;
        if !output.status.success() {
            let message = combined_output(&output.stdout, &output.stderr);
            return Err(ShaderCompileError::SlangcFailed {
                code: output.status.code(),
                message: format!("failed to query slangc version: {message}"),
            });
        }
        let version = combined_output(&output.stdout, &output.stderr)
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        Ok(Self { path, version })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Compile Slang source text held in memory (development tools and
    /// previews). The source is written to an isolated temporary workspace so
    /// diagnostics and dependency hashes behave like file-backed compilation.
    pub fn compile_vulkan_spirv_source(
        &self,
        source: &str,
        module: impl Into<String>,
        entry_point: impl Into<String>,
        stage: ShaderStageKind,
    ) -> Result<CookedShader, ShaderCompileError> {
        let workspace = TempWorkspace::new()?;
        let source_path = workspace.path.join("source.slang");
        fs::write(&source_path, source).map_err(|error| {
            ShaderCompileError::Io(format!("write temporary shader source: {error}"))
        })?;
        let request = SlangCompileRequest::new(source_path, module, entry_point, stage);
        self.compile_vulkan_spirv(&request)
    }

    /// Compile one Slang entry point to a cooked SPIR-V shader artifact.
    pub fn compile_vulkan_spirv(
        &self,
        request: &SlangCompileRequest,
    ) -> Result<CookedShader, ShaderCompileError> {
        if request.module.is_empty() {
            return Err(ShaderCompileError::Reflection(
                "shader module name must not be empty".to_string(),
            ));
        }
        if request.entry_point.is_empty() {
            return Err(ShaderCompileError::Reflection(
                "shader entry point must not be empty".to_string(),
            ));
        }
        if !request.source.is_file() {
            return Err(ShaderCompileError::Io(format!(
                "shader source '{}' does not exist",
                request.source.display()
            )));
        }
        let workspace = TempWorkspace::new()?;
        write_vulkan_core_prelude(&workspace.path)
            .map_err(|error| ShaderCompileError::Io(error.to_string()))?;
        let prelude_path = workspace.path.join(CORE_PRELUDE_FILE_NAME);
        let spv_path = workspace.path.join("shader.spv");
        let reflection_path = workspace.path.join("reflection.json");
        let dep_path = workspace.path.join("shader.d");

        let mut command = Command::new(&self.path);
        command
            .arg("-target")
            .arg("spirv")
            .arg("-profile")
            .arg("spirv_1_3")
            .arg("-matrix-layout-column-major")
            .arg("-fvk-use-entrypoint-name")
            .arg("-entry")
            .arg(&request.entry_point)
            .arg("-stage")
            .arg(request.stage.as_str())
            .arg("-o")
            .arg(&spv_path)
            .arg("-reflection-json")
            .arg(&reflection_path)
            .arg("-depfile")
            .arg(&dep_path)
            .arg("-I")
            .arg(&workspace.path);
        if let Some(parent) = request.source.parent()
            && !parent.as_os_str().is_empty()
        {
            command.arg("-I").arg(parent);
        }
        for include in &request.include_dirs {
            command.arg("-I").arg(include);
        }
        command.arg(&request.source);
        let output = command.output().map_err(|error| {
            ShaderCompileError::SlangcNotFound(format!("{}: {error}", self.path.display()))
        })?;
        if !output.status.success() {
            return Err(ShaderCompileError::SlangcFailed {
                code: output.status.code(),
                message: combined_output(&output.stdout, &output.stderr),
            });
        }

        let spv_bytes = fs::read(&spv_path)
            .map_err(|error| ShaderCompileError::Io(format!("read SPIR-V output: {error}")))?;
        let spirv_words = parse_spirv_words(&spv_bytes)?;
        let reflection_text = fs::read_to_string(&reflection_path).map_err(|error| {
            ShaderCompileError::Reflection(format!("read reflection JSON: {error}"))
        })?;
        let reflection_value: Value = serde_json::from_str(&reflection_text).map_err(|error| {
            ShaderCompileError::Reflection(format!("parse reflection JSON: {error}"))
        })?;
        let layout = parse_slang_reflection(&reflection_text, request.stage)?;
        let workgroup_size = if request.stage == ShaderStageKind::Compute {
            Some(
                parse_workgroup_size(&reflection_value, &request.entry_point).ok_or_else(|| {
                    ShaderCompileError::Reflection(format!(
                        "compute entry point '{}' has no threadGroupSize",
                        request.entry_point
                    ))
                })?,
            )
        } else {
            None
        };

        let dependency_paths = fs::read_to_string(&dep_path)
            .map(|text| parse_depfile(&text))
            .unwrap_or_else(|_| vec![request.source.clone()]);
        let source_hash = compute_source_hash(
            &request.source,
            &dependency_paths,
            &prelude_path,
            &workspace.path,
            &request.module,
            &request.entry_point,
            request.stage,
            &self.version,
        )?;

        let artifact = CookedShader {
            format_version: COOKED_SHADER_FORMAT_VERSION,
            module: request.module.clone(),
            entry_point: request.entry_point.clone(),
            stage: request.stage,
            target: ShaderTarget::VulkanSpirv,
            toolchain: format!("slangc {}", self.version),
            source_hash,
            workgroup_size,
            spirv_words,
            layout,
        };
        artifact.validate()?;
        Ok(artifact)
    }
}

struct TempWorkspace {
    path: PathBuf,
}

impl TempWorkspace {
    fn new() -> Result<Self, ShaderCompileError> {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "resonate-shaderc-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|error| ShaderCompileError::Io(format!("create temp directory: {error}")))?;
        Ok(Self { path })
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn combined_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::new();
    for part in [stdout, stderr] {
        if part.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(part));
    }
    let trimmed = text.trim();
    if trimmed.len() > 16_384 {
        format!("{}...", &trimmed[..16_384])
    } else {
        trimmed.to_string()
    }
}

fn parse_spirv_words(bytes: &[u8]) -> Result<Vec<u32>, ShaderCompileError> {
    if bytes.len() < 20 || !bytes.len().is_multiple_of(4) {
        return Err(ShaderCompileError::SpvInvalid(format!(
            "SPIR-V output has invalid length {} bytes",
            bytes.len()
        )));
    }
    let words: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect();
    if words[0] != 0x0723_0203 {
        return Err(ShaderCompileError::SpvInvalid(format!(
            "SPIR-V magic 0x{:08x} is invalid",
            words[0]
        )));
    }
    Ok(words)
}

fn parse_depfile(text: &str) -> Vec<PathBuf> {
    let mut joined = text.replace("\\\r\n", " ");
    joined = joined.replace("\\\n", " ");
    let mut dependencies = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    let mut in_target = true;
    for character in joined.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            ':' if in_target => {
                in_target = false;
                current.clear();
            }
            c if c.is_whitespace() => {
                if !in_target && !current.is_empty() {
                    dependencies.push(PathBuf::from(std::mem::take(&mut current)));
                } else {
                    current.clear();
                }
            }
            c => current.push(c),
        }
    }
    if !in_target && !current.is_empty() {
        dependencies.push(PathBuf::from(current));
    }
    dependencies
}

#[allow(clippy::too_many_arguments)]
fn compute_source_hash(
    source: &Path,
    dependency_paths: &[PathBuf],
    prelude_path: &Path,
    temp_root: &Path,
    module: &str,
    entry_point: &str,
    stage: ShaderStageKind,
    toolchain_version: &str,
) -> Result<[u8; 32], ShaderCompileError> {
    let source_dir = source.parent().unwrap_or_else(|| Path::new(""));
    let mut inputs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for dependency in dependency_paths {
        if !dependency.is_file() {
            continue;
        }
        let bytes = fs::read(dependency).map_err(|error| {
            ShaderCompileError::Io(format!(
                "read shader dependency '{}': {error}",
                dependency.display()
            ))
        })?;
        let identifier = if dependency == prelude_path || dependency.starts_with(temp_root) {
            dependency
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| CORE_PRELUDE_FILE_NAME.to_string())
        } else {
            dependency
                .strip_prefix(source_dir)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| {
                    dependency
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| dependency.to_string_lossy().to_string())
                })
        };
        inputs.insert(identifier, bytes);
    }
    let source_bytes = fs::read(source).map_err(|error| {
        ShaderCompileError::Io(format!(
            "read shader source '{}': {error}",
            source.display()
        ))
    })?;
    let source_name = source
        .strip_prefix(source_dir)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "shader.slang".to_string());
    inputs.entry(source_name).or_insert(source_bytes);
    inputs
        .entry(CORE_PRELUDE_FILE_NAME.to_string())
        .or_insert_with(|| super::prelude::vulkan_core_prelude().into_bytes());

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"resonate-shader-source-v1\0");
    hasher.update(module.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry_point.as_bytes());
    hasher.update(b"\0");
    hasher.update(stage.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(toolchain_version.as_bytes());
    hasher.update(b"\0");
    for (identifier, bytes) in inputs {
        hasher.update(&(identifier.len() as u64).to_le_bytes());
        hasher.update(identifier.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(*hasher.finalize().as_bytes())
}
