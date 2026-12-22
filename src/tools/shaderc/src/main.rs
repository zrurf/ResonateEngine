//! Development diagnostic CLI for offline Slang compilation and prelude generation.
//!
//! Runtime cooked assets are produced by the unified `resonate-cook` worker and
//! Builder `assets cook`; this CLI reuses the same payload encoders and shared
//! `.rasset` shell for local diagnostics.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use resonate_render::material::{CookedMaterial, parse_material_str};
use resonate_render::shader::{
    CORE_PRELUDE_FILE_NAME, ShaderStageKind, SlangCompileRequest, SlangCompiler,
    vulkan_core_prelude, write_vulkan_core_prelude,
};
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "resonate-shaderc",
    version,
    about = "Resonate offline Slang compiler (development diagnostic)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Development diagnostic: compile one Slang entry point to a .rasset shader
    Compile {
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
        /// Output cooked shader artifact path
        #[arg(long)]
        out: PathBuf,
        /// Additional import/include search directory
        #[arg(long = "include")]
        include_dirs: Vec<PathBuf>,
        /// Explicit slangc executable path (otherwise RESONATE_SLANGC, VULKAN_SDK, or PATH)
        #[arg(long)]
        slangc: Option<PathBuf>,
        /// Emit machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Development diagnostic: cook a `.rmat` material definition to a .rasset
    Material {
        /// Material XML source file
        source: PathBuf,
        /// Output cooked material artifact path
        #[arg(long)]
        out: PathBuf,
        /// Emit machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Write the generated Vulkan Slang core prelude
    Prelude {
        /// Output directory (defaults to stdout)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Emit JSON metadata instead of text
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Compile {
            source,
            module,
            entry,
            stage,
            out,
            include_dirs,
            slangc,
            json,
        } => {
            let stage = ShaderStageKind::parse(&stage)?;
            let compiler = match slangc {
                Some(path) => SlangCompiler::with_path(path)?,
                None => SlangCompiler::discover()?,
            };
            let mut request = SlangCompileRequest::new(&source, &module, &entry, stage);
            for directory in include_dirs {
                request = request.with_include_dir(directory);
            }
            let artifact = compiler.compile_vulkan_spirv(&request)?;
            artifact.write_to_path(&out)?;
            let content_hash = artifact.content_hash()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "succeeded": true,
                        "artifact": out,
                        "module": artifact.module,
                        "entry": artifact.entry_point,
                        "stage": artifact.stage,
                        "target": artifact.target,
                        "toolchain": artifact.toolchain,
                        "source_hash": hex_bytes(&artifact.source_hash),
                        "content_hash": content_hash,
                        "bindings": artifact.layout.bindings.len(),
                        "push_constants": artifact.layout.push_constants.len(),
                        "parameter_blocks": artifact.layout.parameter_blocks.len(),
                        "spirv_words": artifact.spirv_words.len(),
                    }))?
                );
            } else {
                println!(
                    "compiled {}:{} ({}) -> {} [{} bindings, {} push ranges, hash {}]",
                    artifact.module,
                    artifact.entry_point,
                    artifact.stage.as_str(),
                    out.display(),
                    artifact.layout.bindings.len(),
                    artifact.layout.push_constants.len(),
                    &content_hash[..16],
                );
            }
            Ok(())
        }
        Commands::Material { source, out, json } => {
            let text = std::fs::read_to_string(&source)?;
            let definition = parse_material_str(&source.display().to_string(), &text)?;
            let name = definition.name.clone();
            let version = definition.version;
            let shader_model = definition.shader.model.clone();
            let shader_module = definition.shader.module.clone();
            let parameter_count = definition.parameters.len();
            let static_feature_count = definition.static_features.len();
            let cooked = CookedMaterial::new(definition, text.as_bytes())?;
            cooked.write_to_path(&out)?;
            let content_hash = cooked.content_hash()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "succeeded": true,
                        "artifact": out,
                        "name": name,
                        "version": version,
                        "shader_model": shader_model,
                        "shader_module": shader_module,
                        "parameters": parameter_count,
                        "static_features": static_feature_count,
                        "format_version": cooked.format_version,
                        "source_hash": hex_bytes(&cooked.source_hash),
                        "content_hash": content_hash,
                    }))?
                );
            } else {
                println!(
                    "cooked material {} (v{}) -> {} [{} parameters, {} static features, hash {}]",
                    name,
                    version,
                    out.display(),
                    parameter_count,
                    static_feature_count,
                    &content_hash[..16],
                );
            }
            Ok(())
        }
        Commands::Prelude { out, json } => {
            if let Some(directory) = out {
                let path = write_vulkan_core_prelude(&directory)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "prelude": path,
                            "file_name": CORE_PRELUDE_FILE_NAME,
                        }))?
                    );
                } else {
                    println!("{}", path.display());
                }
            } else if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "file_name": CORE_PRELUDE_FILE_NAME,
                        "source": vulkan_core_prelude(),
                    }))?
                );
            } else {
                print!("{}", vulkan_core_prelude());
            }
            Ok(())
        }
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}
