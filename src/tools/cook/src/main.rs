//! Offline cooked asset worker.
//!
//! Cooks shader and material sources into kind-owned payloads and writes the
//! shared `.rasset` container. Builder invokes this worker as a subprocess and
//! consumes its structured artifact/result events.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use clap::{Args, Parser, Subcommand};
use resonate_assets::{
    AssetDependency, AssetDependencyKind, AssetFormatRegistry, AssetId, AssetKindRegistry,
    AssetRecord, BlobStore, CatalogCompatibility, CatalogFile, ContentHash, PayloadContainer,
    decode_rasset, encode_rasset,
};
use resonate_render::image::{
    COOKED_PNG_FORMAT, COOKED_PNG_FORMAT_VERSION, COOKED_PNG_KIND, PngImage,
};
use resonate_render::material::{
    COOKED_MATERIAL_FORMAT_VERSION, COOKED_MATERIAL_KIND, CookedMaterial, parse_material_str,
};
use resonate_render::mesh::{
    COOKED_MESH_FORMAT, COOKED_MESH_FORMAT_VERSION, COOKED_MESH_KIND, parse_raw_mesh_json,
};
use resonate_render::register_builtin_asset_types;
use resonate_render::shader::{
    COOKED_SHADER_FORMAT, COOKED_SHADER_FORMAT_VERSION, COOKED_SHADER_KIND, ShaderStageKind,
    SlangCompileRequest, SlangCompiler,
};
use resonate_render::texture::{
    COOKED_TEXTURE_KIND, COOKED_TEXTURE_RAW_FORMAT, COOKED_TEXTURE_RAW_FORMAT_VERSION,
    read_raw_texture_source,
};
use serde_json::{Map, Value, json};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Parser)]
#[command(
    name = "resonate-cook",
    version,
    about = "Resonate offline cooked asset worker"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Compile one Slang entry point into a resonate.shader .rasset
    Shader {
        /// Slang source file
        source: PathBuf,
        /// Logical shader module name recorded in the artifact
        #[arg(long)]
        module: String,
        /// Entry point name
        #[arg(long)]
        entry: String,
        /// Entry point stage: vertex, fragment, or compute
        #[arg(long)]
        stage: String,
        /// Additional import/include search directory
        #[arg(long = "include")]
        include_dirs: Vec<PathBuf>,
        /// Explicit slangc executable path
        #[arg(long)]
        slangc: Option<PathBuf>,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Cook one .rmat material definition into a resonate.material .rasset
    Material {
        /// Material XML source file
        source: PathBuf,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Cook one .mesh.json raw mesh into a resonate.mesh.raw .rasset
    Mesh {
        /// Mesh JSON source file
        source: PathBuf,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Validate one canonical PNG and publish it as a self-describing image asset
    Png {
        /// PNG source file
        source: PathBuf,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Cook one .texture.json raw RGBA texture into a resonate.texture2d.raw .rasset
    Texture {
        /// Raw texture source JSON file
        source: PathBuf,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Validate a cooked asset with the shared decoders
    Verify {
        /// Cooked asset file to validate
        file: PathBuf,
        /// Expected payload format ID (required for self-describing/opaque containers)
        #[arg(long)]
        format: Option<String>,
        /// Expected payload format version
        #[arg(long)]
        format_version: Option<u32>,
        /// Container policy: rasset (default), self-describing, or opaque
        #[arg(long)]
        container: Option<String>,
        /// Emit a machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Encode a binary catalog snapshot from a JSON description
    Catalog {
        /// JSON catalog description input
        #[arg(long)]
        input: PathBuf,
        /// Output catalog path (explicit; multiple catalogs/content roots are allowed)
        #[arg(long)]
        out: PathBuf,
        /// Emit a machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Pack cooked artifacts into content blobs under a content root
    BlobPack {
        /// JSON file list input: {"files":[{"path":"...","hash":"<blake3>"}]}
        #[arg(long)]
        input: PathBuf,
        /// Content root directory containing blobs/
        #[arg(long)]
        content: PathBuf,
        /// Maximum payload bytes per blob (a single larger chunk gets its own blob)
        #[arg(long, default_value_t = 64 * 1024 * 1024)]
        max_blob_bytes: u64,
        /// Emit a machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Args)]
struct ReportArgs {
    /// Output cooked asset path
    #[arg(long)]
    out: PathBuf,
    /// Stable job identifier used in summaries
    #[arg(long)]
    job_id: Option<String>,
    /// Output path relative to the artifact root for subprocess events
    #[arg(long)]
    output_relative: Option<String>,
    /// Resource URI for subprocess artifact events
    #[arg(long)]
    asset_uri: Option<String>,
    /// Builder plan identifier
    #[arg(long)]
    plan_id: Option<String>,
    /// Builder task identifier
    #[arg(long)]
    task_id: Option<String>,
    /// Emit JSON-line subprocess protocol events on stdout
    #[arg(long, conflicts_with = "json")]
    events: bool,
    /// Emit a single JSON summary on stdout
    #[arg(long)]
    json: bool,
}

#[derive(Debug)]
struct CookPayload {
    kind_id: &'static str,
    format_id: &'static str,
    format_version: u32,
    container: PayloadContainer,
    payload: Vec<u8>,
    source_hash: [u8; 32],
    details: Map<String, Value>,
}

#[derive(Debug)]
struct CookSummary {
    job_id: Option<String>,
    kind_id: &'static str,
    format_id: &'static str,
    format_version: u32,
    container: &'static str,
    output: PathBuf,
    output_relative: String,
    size: usize,
    content_hash: String,
    payload_size: usize,
    payload_blake3: String,
    source_hash: String,
    details: Map<String, Value>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Commands::Shader {
            source,
            module,
            entry,
            stage,
            include_dirs,
            slangc,
            report,
        } => {
            let job_label = format!("{module}:{entry}");
            execute_job(report, &job_label, |_| {
                let stage = ShaderStageKind::parse(&stage).map_err(|error| error.to_string())?;
                let compiler = match slangc {
                    Some(path) => SlangCompiler::with_path(path),
                    None => SlangCompiler::discover(),
                }
                .map_err(|error| error.to_string())?;
                let mut request = SlangCompileRequest::new(&source, module, entry, stage);
                for directory in include_dirs {
                    request = request.with_include_dir(directory);
                }
                let artifact = compiler
                    .compile_vulkan_spirv(&request)
                    .map_err(|error| error.to_string())?;
                let payload = artifact.to_payload().map_err(|error| error.to_string())?;
                let mut details = Map::new();
                details.insert("module".to_string(), json!(artifact.module));
                details.insert("entry_point".to_string(), json!(artifact.entry_point));
                details.insert("stage".to_string(), json!(artifact.stage.as_str()));
                details.insert("target".to_string(), json!(artifact.target.as_str()));
                details.insert("toolchain".to_string(), json!(artifact.toolchain));
                details.insert(
                    "bindings".to_string(),
                    json!(artifact.layout.bindings.len()),
                );
                details.insert(
                    "push_constants".to_string(),
                    json!(artifact.layout.push_constants.len()),
                );
                details.insert(
                    "parameter_blocks".to_string(),
                    json!(artifact.layout.parameter_blocks.len()),
                );
                details.insert("spirv_words".to_string(), json!(artifact.spirv_words.len()));
                Ok(CookPayload {
                    kind_id: COOKED_SHADER_KIND,
                    format_id: COOKED_SHADER_FORMAT,
                    format_version: COOKED_SHADER_FORMAT_VERSION,
                    container: PayloadContainer::Rasset,
                    payload,
                    source_hash: artifact.source_hash,
                    details,
                })
            })
        }
        Commands::Material { source, report } => execute_job(report, "material", |_| {
            let text = fs::read_to_string(&source)
                .map_err(|error| format!("read material source '{}': {error}", source.display()))?;
            let definition = parse_material_str(&source.display().to_string(), &text)
                .map_err(|error| error.to_string())?;
            let mut details = Map::new();
            details.insert("name".to_string(), json!(definition.name));
            details.insert("version".to_string(), json!(definition.version));
            details.insert("shader_model".to_string(), json!(definition.shader.model));
            details.insert("shader_module".to_string(), json!(definition.shader.module));
            details.insert("parameters".to_string(), json!(definition.parameters.len()));
            details.insert(
                "static_features".to_string(),
                json!(definition.static_features.len()),
            );
            let cooked =
                CookedMaterial::new(definition, text.as_bytes()).map_err(|e| e.to_string())?;
            let payload = cooked.to_payload().map_err(|error| error.to_string())?;
            Ok(CookPayload {
                kind_id: COOKED_MATERIAL_KIND,
                format_id: COOKED_MATERIAL_KIND,
                format_version: COOKED_MATERIAL_FORMAT_VERSION,
                container: PayloadContainer::Rasset,
                payload,
                source_hash: cooked.source_hash,
                details,
            })
        }),
        Commands::Mesh { source, report } => execute_job(report, "mesh", |_| {
            let text = fs::read_to_string(&source)
                .map_err(|error| format!("read mesh source '{}': {error}", source.display()))?;
            let mesh = parse_raw_mesh_json(&text).map_err(|error| error.to_string())?;
            let payload = mesh.to_payload().map_err(|error| error.to_string())?;
            let mut details = Map::new();
            details.insert("vertices".to_string(), json!(mesh.vertex_count()));
            details.insert("indices".to_string(), json!(mesh.index_count()));
            details.insert("triangles".to_string(), json!(mesh.triangle_count()));
            Ok(CookPayload {
                kind_id: COOKED_MESH_KIND,
                format_id: COOKED_MESH_FORMAT,
                format_version: COOKED_MESH_FORMAT_VERSION,
                container: PayloadContainer::Rasset,
                payload,
                source_hash: *blake3::hash(text.as_bytes()).as_bytes(),
                details,
            })
        }),
        Commands::Png { source, report } => execute_job(report, "png", |_| {
            let bytes = fs::read(&source)
                .map_err(|error| format!("read PNG source '{}': {error}", source.display()))?;
            let image = PngImage::from_bytes(&bytes).map_err(|error| error.to_string())?;
            let mut details = Map::new();
            details.insert("width".to_string(), json!(image.width));
            details.insert("height".to_string(), json!(image.height));
            details.insert("bit_depth".to_string(), json!(image.bit_depth));
            details.insert("color_type".to_string(), json!(image.color_type.code()));
            details.insert("interlaced".to_string(), json!(image.interlaced));
            Ok(CookPayload {
                kind_id: COOKED_PNG_KIND,
                format_id: COOKED_PNG_FORMAT,
                format_version: COOKED_PNG_FORMAT_VERSION,
                container: PayloadContainer::SelfDescribing,
                payload: bytes.clone(),
                source_hash: *blake3::hash(&bytes).as_bytes(),
                details,
            })
        }),
        Commands::Texture { source, report } => execute_job(report, "texture", |_| {
            let texture = read_raw_texture_source(&source).map_err(|error| error.to_string())?;
            let payload = texture.to_payload().map_err(|error| error.to_string())?;
            let mut details = Map::new();
            details.insert("width".to_string(), json!(texture.width));
            details.insert("height".to_string(), json!(texture.height));
            details.insert("format".to_string(), json!(texture.format.as_str()));
            details.insert("pixel_bytes".to_string(), json!(texture.pixels.len()));
            Ok(CookPayload {
                kind_id: COOKED_TEXTURE_KIND,
                format_id: COOKED_TEXTURE_RAW_FORMAT,
                format_version: COOKED_TEXTURE_RAW_FORMAT_VERSION,
                container: PayloadContainer::Rasset,
                source_hash: *blake3::hash(&payload).as_bytes(),
                payload,
                details,
            })
        }),
        Commands::Verify {
            file,
            format,
            format_version,
            container,
            json,
        } => verify_command(
            &file,
            format.as_deref(),
            format_version,
            container.as_deref(),
            json,
        ),
        Commands::Catalog { input, out, json } => catalog_command(&input, &out, json),
        Commands::BlobPack {
            input,
            content,
            max_blob_bytes,
            json,
        } => blob_pack_command(&input, &content, max_blob_bytes, json),
    }
}

fn execute_job(
    args: ReportArgs,
    label: &str,
    job: impl FnOnce(&Path) -> Result<CookPayload, String>,
) -> Result<(), String> {
    let reporter = Reporter::new(args)?;
    let out_path = reporter.args.out.clone();
    let output_relative = reporter
        .args
        .output_relative
        .clone()
        .or_else(|| {
            out_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "asset.rasset".to_string());
    reporter.started(format!("cook {label}"));
    let result = (|| -> Result<CookSummary, String> {
        let CookPayload {
            kind_id,
            format_id,
            format_version,
            container,
            payload,
            source_hash,
            details,
        } = job(&out_path)?;
        let container_name = match container {
            PayloadContainer::Rasset => "rasset",
            PayloadContainer::SelfDescribing => "self-describing",
            PayloadContainer::Opaque => "opaque",
        };
        let (bytes, payload_size, payload_blake3) = match container {
            PayloadContainer::Rasset => {
                let bytes = encode_rasset(format_id, format_version, &payload)
                    .map_err(|error| error.to_string())?;
                let view = decode_rasset(&bytes).map_err(|error| error.to_string())?;
                let payload_size = view.payload.len();
                let payload_blake3 = view.payload_blake3;
                (bytes, payload_size, payload_blake3)
            }
            PayloadContainer::SelfDescribing | PayloadContainer::Opaque => {
                let payload_size = payload.len();
                let hash = *blake3::hash(&payload).as_bytes();
                (payload, payload_size, hash)
            }
        };
        write_atomic(&out_path, &bytes)?;
        Ok(CookSummary {
            job_id: reporter.args.job_id.clone(),
            kind_id,
            format_id,
            format_version,
            container: container_name,
            output: out_path.clone(),
            output_relative: output_relative.clone(),
            size: bytes.len(),
            content_hash: hex_bytes(blake3::hash(&bytes).as_bytes()),
            payload_size,
            payload_blake3: hex_bytes(&payload_blake3),
            source_hash: hex_bytes(&source_hash),
            details,
        })
    })();
    match result {
        Ok(summary) => {
            reporter.progress(1, 1, format!("cooked {label}"));
            reporter.artifact(&summary);
            if reporter.args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary_json(&summary))
                        .map_err(|error| error.to_string())?
                );
            } else if !reporter.args.events {
                println!(
                    "cooked {} / {} (format {}) -> {} [{} bytes, hash {}]",
                    summary.kind_id,
                    summary.format_id,
                    summary.format_version,
                    summary.output.display(),
                    summary.size,
                    &summary.content_hash[..16]
                );
            }
            reporter.result(
                true,
                0,
                reporter.started.elapsed().as_millis(),
                format!("cooked {label}"),
            );
            Ok(())
        }
        Err(error) => {
            reporter.diagnostic("asset.cook-failed", &error);
            if reporter.args.json {
                println!(
                    "{}",
                    json!({
                        "succeeded": false,
                        "job_id": reporter.args.job_id,
                        "error": error,
                    })
                );
            }
            reporter.result(
                false,
                1,
                reporter.started.elapsed().as_millis(),
                format!("cook {label} failed"),
            );
            Err(error)
        }
    }
}

fn verify_command(
    file: &Path,
    expected_format: Option<&str>,
    expected_version: Option<u32>,
    container: Option<&str>,
    json: bool,
) -> Result<(), String> {
    let bytes =
        fs::read(file).map_err(|error| format!("read asset '{}': {error}", file.display()))?;
    let container = container.unwrap_or("rasset");
    let summary = match container {
        "rasset" => {
            let view = decode_rasset(&bytes).map_err(|error| error.to_string())?;
            if let Some(format) = expected_format
                && view.format_id != format
            {
                return Err(format!(
                    "expected asset format '{format}', found '{}'",
                    view.format_id
                ));
            }
            if let Some(version) = expected_version
                && view.format_version != version
            {
                return Err(format!(
                    "expected format version {version}, found {}",
                    view.format_version
                ));
            }
            json!({
                "succeeded": true,
                "file": file,
                "container": "rasset",
                "format_id": view.format_id,
                "format_version": view.format_version,
                "flags": view.flags,
                "payload_size": view.payload.len(),
                "payload_blake3": hex_bytes(&view.payload_blake3),
                "file_blake3": hex_bytes(blake3::hash(&bytes).as_bytes()),
            })
        }
        "self-describing" | "opaque" => {
            let format = expected_format.ok_or_else(|| {
                "--format is required when verifying a self-describing or opaque asset".to_string()
            })?;
            let mut kinds = AssetKindRegistry::new();
            let mut formats = AssetFormatRegistry::new();
            register_builtin_asset_types(&mut kinds, &mut formats)
                .map_err(|error| error.to_string())?;
            let descriptor = formats
                .get(format)
                .ok_or_else(|| format!("unknown asset format '{format}'"))?;
            let expected_container = if container == "opaque" {
                PayloadContainer::Opaque
            } else {
                PayloadContainer::SelfDescribing
            };
            if descriptor.container() != expected_container {
                return Err(format!(
                    "format '{format}' uses the '{}' container, not '{container}'",
                    descriptor.container()
                ));
            }
            let version = expected_version.unwrap_or(descriptor.format_version);
            let decoded = if expected_container == PayloadContainer::Opaque {
                formats.decode_opaque(format, version, &bytes)
            } else {
                formats.decode_self_describing(format, version, &bytes)
            }
            .map_err(|error| error.to_string())?;
            let hash = hex_bytes(blake3::hash(&bytes).as_bytes());
            json!({
                "succeeded": true,
                "file": file,
                "container": container,
                "format_id": decoded.format_id,
                "format_version": decoded.format_version,
                "payload_size": bytes.len(),
                "payload_blake3": hash,
                "file_blake3": hash,
            })
        }
        other => {
            return Err(format!(
                "unsupported container policy '{other}'; expected rasset, self-describing, or opaque"
            ));
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "valid {} asset: format={} v{} size={} bytes",
            summary["container"].as_str().unwrap_or(container),
            summary["format_id"].as_str().unwrap_or("?"),
            summary["format_version"].as_u64().unwrap_or(0),
            summary["payload_size"].as_u64().unwrap_or(0),
        );
    }
    Ok(())
}

fn catalog_command(input: &Path, out: &Path, json: bool) -> Result<(), String> {
    let text = fs::read_to_string(input)
        .map_err(|error| format!("read catalog description '{}': {error}", input.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("parse catalog description '{}': {error}", input.display()))?;
    let generation = value.get("generation").and_then(Value::as_u64).unwrap_or(1);
    let compatibility = match value.get("compatibility") {
        Some(compat) if compat.is_object() => CatalogCompatibility {
            format_version: compat
                .get("format_version")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32,
            engine_version: compat
                .get("engine_version")
                .and_then(Value::as_str)
                .map(str::to_string),
            target_platform: compat
                .get("target_platform")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        Some(_) => return Err("catalog compatibility must be an object".to_string()),
        None => CatalogCompatibility::new(1),
    };
    let records_value = value
        .get("records")
        .and_then(Value::as_array)
        .ok_or_else(|| "catalog description requires a records array".to_string())?;
    let mut records = Vec::with_capacity(records_value.len());
    for record in records_value {
        let id = record
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "catalog record requires u64 id".to_string())?;
        let kind = record
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .ok_or_else(|| "catalog record requires non-empty kind".to_string())?
            .to_string();
        let format = record
            .get("format")
            .and_then(Value::as_str)
            .filter(|format| !format.is_empty())
            .ok_or_else(|| format!("catalog record {id} requires non-empty format"))?
            .to_string();
        let format_version = record
            .get("format_version")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("catalog record {} requires format_version", id))?
            as u32;
        let size_hint = record.get("size_hint").and_then(Value::as_u64).unwrap_or(0);
        let mut chunks = Vec::new();
        for chunk in record
            .get("chunks")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("catalog record {id} requires chunks array"))?
        {
            let hex = chunk
                .as_str()
                .ok_or_else(|| format!("catalog record {id} chunk must be a hex string"))?;
            let hash = ContentHash::from_hex(hex)
                .map_err(|error| format!("catalog record {id} chunk hash: {error}"))?;
            chunks.push(hash);
        }
        let mut dependencies = Vec::new();
        if let Some(deps) = record.get("dependencies").and_then(Value::as_array) {
            for dep in deps {
                let asset_id = dep
                    .get("asset_id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| format!("catalog record {id} dependency requires asset_id"))?;
                let kind = match dep.get("kind").and_then(Value::as_str).unwrap_or("strong") {
                    "strong" => AssetDependencyKind::Strong,
                    "optional" => AssetDependencyKind::Optional,
                    "weak" => AssetDependencyKind::Weak,
                    other => {
                        return Err(format!(
                            "catalog record {id} dependency has invalid kind '{other}'"
                        ));
                    }
                };
                dependencies.push(AssetDependency {
                    asset_id: AssetId(asset_id),
                    kind,
                });
            }
        }
        records.push(AssetRecord {
            id: AssetId(id),
            kind,
            format,
            format_version,
            chunks,
            size_hint,
            dependencies,
        });
    }
    let file = CatalogFile {
        generation,
        compatibility,
        records,
    };
    let bytes = file.encode().map_err(|error| error.to_string())?;
    write_atomic(out, &bytes)?;
    let summary = json!({
        "succeeded": true,
        "output": out,
        "size": bytes.len(),
        "generation": generation,
        "records": file.records.len(),
        "file_blake3": hex_bytes(blake3::hash(&bytes).as_bytes()),
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "wrote catalog {} ({} records, {} bytes)",
            out.display(),
            file.records.len(),
            bytes.len()
        );
    }
    Ok(())
}

fn blob_pack_command(
    input: &Path,
    content: &Path,
    max_blob_bytes: u64,
    json: bool,
) -> Result<(), String> {
    if max_blob_bytes == 0 {
        return Err("--max-blob-bytes must be greater than zero".to_string());
    }
    let text = fs::read_to_string(input)
        .map_err(|error| format!("read blob pack input '{}': {error}", input.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("parse blob pack input '{}': {error}", input.display()))?;
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| "blob pack input requires a files array".to_string())?;
    let store = BlobStore::open(content).map_err(|error| error.to_string())?;
    let mut pending: BTreeMap<ContentHash, Vec<u8>> = BTreeMap::new();
    let mut file_count = 0usize;
    let mut reused = 0usize;
    for file in files {
        let path = file
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| "blob pack file entry requires non-empty path".to_string())?;
        let bytes =
            fs::read(path).map_err(|error| format!("read blob pack artifact '{path}': {error}"))?;
        let hash = ContentHash::hash(&bytes);
        if let Some(expected) = file.get("hash").and_then(Value::as_str) {
            let expected = ContentHash::from_hex(expected)
                .map_err(|error| format!("blob pack artifact '{path}' hash: {error}"))?;
            if expected != hash {
                return Err(format!(
                    "blob pack artifact '{path}' hash mismatch: expected {expected}, got {hash}"
                ));
            }
        }
        file_count += 1;
        if store
            .contains_chunk(&hash)
            .map_err(|error| error.to_string())?
            || pending.contains_key(&hash)
        {
            reused += 1;
            continue;
        }
        pending.insert(hash, bytes);
    }

    let mut blobs = Vec::new();
    let mut chunks_added = 0usize;
    let mut batch: Vec<Vec<u8>> = Vec::new();
    let mut batch_bytes = 0u64;
    for bytes in pending.into_values() {
        let length = bytes.len() as u64;
        if !batch.is_empty() && batch_bytes.saturating_add(length) > max_blob_bytes {
            let written = store
                .write_blob_chunks(&batch)
                .map_err(|error| error.to_string())?;
            blobs.push(written.blob.to_hex());
            chunks_added += written.chunk_count;
            batch.clear();
            batch_bytes = 0;
        }
        batch.push(bytes);
        batch_bytes = batch_bytes.saturating_add(length);
    }
    if !batch.is_empty() {
        let written = store
            .write_blob_chunks(&batch)
            .map_err(|error| error.to_string())?;
        blobs.push(written.blob.to_hex());
        chunks_added += written.chunk_count;
    }

    let summary = json!({
        "succeeded": true,
        "content": content.display().to_string(),
        "files": file_count,
        "chunks_added": chunks_added,
        "chunks_reused": reused,
        "blob_count": blobs.len(),
        "blobs": blobs,
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "packed {} chunks into {} blobs ({} reused)",
            chunks_added,
            blobs.len(),
            reused
        );
    }
    Ok(())
}

fn summary_json(summary: &CookSummary) -> Value {
    let mut object = Map::new();
    object.insert("succeeded".to_string(), json!(true));
    object.insert("job_id".to_string(), json!(summary.job_id));
    object.insert("kind_id".to_string(), json!(summary.kind_id));
    object.insert("format_id".to_string(), json!(summary.format_id));
    object.insert("format_version".to_string(), json!(summary.format_version));
    object.insert("container".to_string(), json!(summary.container));
    object.insert(
        "output".to_string(),
        json!(summary.output.display().to_string()),
    );
    object.insert(
        "output_relative".to_string(),
        json!(summary.output_relative),
    );
    object.insert("size".to_string(), json!(summary.size));
    object.insert("content_hash".to_string(), json!(summary.content_hash));
    object.insert("payload_size".to_string(), json!(summary.payload_size));
    object.insert("payload_blake3".to_string(), json!(summary.payload_blake3));
    object.insert("source_hash".to_string(), json!(summary.source_hash));
    for (key, value) in &summary.details {
        object.insert(key.clone(), value.clone());
    }
    Value::Object(object)
}

struct Reporter {
    args: ReportArgs,
    started: Instant,
}

impl Reporter {
    fn new(args: ReportArgs) -> Result<Self, String> {
        if args.events && args.json {
            return Err("--events and --json cannot be combined".to_string());
        }
        Ok(Self {
            args,
            started: Instant::now(),
        })
    }

    fn emit(&self, event: Value) {
        if self.args.events
            && let Ok(line) = serde_json::to_string(&event)
        {
            println!("{line}");
        }
    }

    fn base(&self, kind: &str) -> Map<String, Value> {
        let mut object = Map::new();
        object.insert("protocol".to_string(), json!(1));
        object.insert("type".to_string(), json!(kind));
        if let Some(plan_id) = &self.args.plan_id {
            object.insert("planId".to_string(), json!(plan_id));
        }
        if let Some(task_id) = &self.args.task_id {
            object.insert("taskId".to_string(), json!(task_id));
        }
        object
    }

    fn started(&self, message: String) {
        let mut event = self.base("started");
        event.insert("message".to_string(), json!(message));
        self.emit(Value::Object(event));
    }

    fn progress(&self, current: u32, total: u32, message: String) {
        let mut event = self.base("progress");
        event.insert("current".to_string(), json!(current));
        event.insert("total".to_string(), json!(total));
        event.insert("message".to_string(), json!(message));
        self.emit(Value::Object(event));
    }

    fn artifact(&self, summary: &CookSummary) {
        let uri = self
            .args
            .asset_uri
            .clone()
            .unwrap_or_else(|| "artifact://cooked/output.rasset".to_string());
        let mut event = self.base("artifact");
        event.insert(
            "artifact".to_string(),
            json!({
                "uri": uri,
                "relativePath": summary.output_relative,
                "size": summary.size,
                "contentBlake3": summary.content_hash,
                "kindId": summary.kind_id,
                "formatId": summary.format_id,
                "formatVersion": summary.format_version,
                "container": summary.container,
            }),
        );
        self.emit(Value::Object(event));
    }

    fn diagnostic(&self, code: &str, message: &str) {
        let mut event = self.base("diagnostic");
        event.insert(
            "diagnostic".to_string(),
            json!({
                "code": code,
                "severity": "error",
                "message": message,
            }),
        );
        self.emit(Value::Object(event));
    }

    fn result(&self, succeeded: bool, exit_code: u32, duration_ms: u128, message: String) {
        let mut event = self.base("result");
        event.insert("succeeded".to_string(), json!(succeeded));
        event.insert("exitCode".to_string(), json!(exit_code));
        event.insert("durationMs".to_string(), json!(duration_ms));
        event.insert("message".to_string(), json!(message));
        self.emit(Value::Object(event));
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create output directory '{}': {error}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "asset.rasset".to_string());
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(
        ".{file_name}.{}.{sequence}.tmp",
        std::process::id()
    ));
    fs::write(&temp, bytes)
        .map_err(|error| format!("write temporary output '{}': {error}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("publish output '{}': {error}", path.display()));
    }
    Ok(())
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}
