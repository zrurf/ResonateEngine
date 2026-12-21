//! `schemac` command-line interface
//!
//! Subcommands:
//! - `schemac check <paths...> [--json]`
//! - `schemac lock <paths...> [--json]`
//! - `schemac gen <paths...> --out-dir <dir> [--lang rust,csharp,metadata] [--json]`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use resonate_schemas::codegen::{
    csharp_file_name, generate_csharp, generate_metadata_json, generate_rust, metadata_file_name,
    rust_file_name,
};
use resonate_schemas::lockfile::{
    check_lock, load_lock, lock_path_for_dir, update_lock, write_lock,
};
use resonate_schemas::{CompiledModule, Diagnostic, DiagnosticBag, SourceFile, compile};

#[derive(Debug, Parser)]
#[command(name = "schemac", version, about = "Resonate schema compiler")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Validate schemas and their lockfiles
    Check {
        /// Schema files or directories to compile
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Emit diagnostics as a JSON array
        #[arg(long)]
        json: bool,
    },
    /// Validate schemas and write schemas.lock.json
    Lock {
        /// Schema files or directories to compile
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Emit diagnostics as JSON
        #[arg(long)]
        json: bool,
    },
    /// Generate Rust, C#, and metadata outputs
    Gen {
        /// Schema files or directories to compile
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Output directory for generated files
        #[arg(long)]
        out_dir: PathBuf,
        /// Comma-separated languages: rust,csharp,metadata
        #[arg(long, value_delimiter = ',', default_value = "rust,csharp,metadata")]
        lang: Vec<String>,
        /// Emit the generated file list as JSON
        #[arg(long)]
        json: bool,
    },
}

enum Action {
    Check,
    Lock,
    Gen {
        out_dir: PathBuf,
        langs: Vec<String>,
    },
}

struct Options {
    action: Action,
    paths: Vec<PathBuf>,
    json: bool,
}

fn collect_schema_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in paths {
        let metadata = std::fs::metadata(path)
            .map_err(|error| format!("cannot read '{}': {error}", path.display()))?;
        if metadata.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
                .map_err(|error| format!("cannot read directory '{}': {error}", path.display()))?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|entry| entry.extension().is_some_and(|ext| ext == "rschema"))
                .collect();
            entries.sort();
            files.extend(entries);
        } else {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        return Err("no .rschema files found".to_string());
    }
    Ok(files)
}

fn read_sources(files: &[PathBuf], diags: &mut DiagnosticBag) -> Vec<SourceFile> {
    let mut sources = Vec::new();
    for file in files {
        let display = file.to_string_lossy().to_string();
        match std::fs::read(file) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => sources.push(SourceFile::new(display, text)),
                Err(_) => diags.error(
                    &display,
                    1,
                    1,
                    "schema.invalid-utf8",
                    "schema file must be valid UTF-8",
                ),
            },
            Err(error) => diags.error(
                &display,
                1,
                1,
                "schema.io",
                format!("failed to read schema file: {error}"),
            ),
        }
    }
    sources
}

fn group_modules(
    schema: &resonate_schemas::CompiledSchema,
) -> BTreeMap<PathBuf, Vec<&CompiledModule>> {
    let mut by_dir: BTreeMap<PathBuf, Vec<&CompiledModule>> = BTreeMap::new();
    for module in schema.modules.values() {
        let dir = Path::new(&module.file)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        by_dir.entry(dir).or_default().push(module);
    }
    by_dir
}

fn emit_diagnostics(diags: &[Diagnostic], json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(diags).unwrap_or_else(|_| "[]".to_string())
        );
    } else {
        for diagnostic in diags {
            eprintln!("{diagnostic}");
        }
    }
}

fn has_errors(diags: &[Diagnostic]) -> bool {
    diags
        .iter()
        .any(|diagnostic| diagnostic.severity == resonate_schemas::Severity::Error)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let options = match cli.command {
        Commands::Check { paths, json } => Options {
            action: Action::Check,
            paths,
            json,
        },
        Commands::Lock { paths, json } => Options {
            action: Action::Lock,
            paths,
            json,
        },
        Commands::Gen {
            paths,
            out_dir,
            lang,
            json,
        } => Options {
            action: Action::Gen {
                out_dir,
                langs: lang,
            },
            paths,
            json,
        },
    };
    let json = options.json;
    let files = match collect_schema_files(&options.paths) {
        Ok(files) => files,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let mut io_diags = DiagnosticBag::new();
    let sources = read_sources(&files, &mut io_diags);
    if io_diags.has_errors() {
        let diags = io_diags.into_sorted_vec();
        emit_diagnostics(&diags, json);
        return ExitCode::from(1);
    }
    let schema = compile(&sources);
    let mut diags: Vec<Diagnostic> = schema.diagnostics.clone();
    if has_errors(&diags) {
        emit_diagnostics(&diags, json);
        return ExitCode::from(1);
    }

    match &options.action {
        Action::Check => {
            let mut check_diags = DiagnosticBag::new();
            for (dir, modules) in group_modules(&schema) {
                let lock_path = lock_path_for_dir(&dir);
                let display = lock_path.to_string_lossy().to_string();
                let mut dir_diags = DiagnosticBag::new();
                let Some(lock) = load_lock(&lock_path, &display, &mut dir_diags) else {
                    if !dir_diags.has_errors() {
                        dir_diags.error(
                            &display,
                            1,
                            1,
                            "lock.missing",
                            "schemas.lock.json is missing; run schemac lock",
                        );
                    }
                    check_diags.extend(dir_diags.into_sorted_vec());
                    continue;
                };
                check_lock(&modules, &lock, &display, &mut dir_diags);
                check_diags.extend(dir_diags.into_sorted_vec());
            }
            diags.extend(check_diags.into_sorted_vec());
            if json {
                emit_diagnostics(&diags, true);
            } else if !has_errors(&diags) {
                println!("schemas ok");
            } else {
                emit_diagnostics(&diags, false);
            }
            if has_errors(&diags) {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Action::Lock => {
            let mut lock_diags = DiagnosticBag::new();
            let mut written = Vec::new();
            for (dir, modules) in group_modules(&schema) {
                let lock_path = lock_path_for_dir(&dir);
                let display = lock_path.to_string_lossy().to_string();
                let mut dir_diags = DiagnosticBag::new();
                let previous = load_lock(&lock_path, &display, &mut dir_diags);
                if dir_diags.has_errors() {
                    lock_diags.extend(dir_diags.into_sorted_vec());
                    continue;
                }
                let lock = update_lock(&modules, previous.as_ref(), &display, &mut dir_diags);
                if !dir_diags.has_errors() {
                    if let Err(error) = write_lock(&lock_path, &lock) {
                        dir_diags.error(
                            &display,
                            1,
                            1,
                            "lock.io",
                            format!("failed to write lockfile: {error}"),
                        );
                    } else {
                        written.push(display);
                    }
                }
                lock_diags.extend(dir_diags.into_sorted_vec());
            }
            diags.extend(lock_diags.into_sorted_vec());
            if json {
                if has_errors(&diags) {
                    emit_diagnostics(&diags, true);
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "locks": written,
                        }))
                        .unwrap_or_default()
                    );
                }
            } else if has_errors(&diags) {
                emit_diagnostics(&diags, false);
            } else {
                for path in &written {
                    println!("locked {path}");
                }
            }
            if has_errors(&diags) {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Action::Gen { out_dir, langs } => {
            if let Err(error) = std::fs::create_dir_all(out_dir) {
                eprintln!(
                    "cannot create output directory '{}': {error}",
                    out_dir.display()
                );
                return ExitCode::from(1);
            }
            let mut generated = Vec::new();
            for module in schema.modules.values() {
                for lang in langs {
                    let (name, content) = match lang.as_str() {
                        "rust" => (rust_file_name(&module.name), generate_rust(module)),
                        "csharp" => (csharp_file_name(&module.name), generate_csharp(module)),
                        "metadata" => (
                            metadata_file_name(&module.name),
                            generate_metadata_json(module),
                        ),
                        other => {
                            eprintln!("unknown language '{other}'");
                            return ExitCode::from(2);
                        }
                    };
                    let path = out_dir.join(name);
                    if let Err(error) = std::fs::write(&path, content) {
                        eprintln!("failed to write '{}': {error}", path.display());
                        return ExitCode::from(1);
                    }
                    generated.push(path.to_string_lossy().to_string());
                }
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "generated": generated,
                    }))
                    .unwrap_or_default()
                );
            } else {
                for path in &generated {
                    println!("generated {path}");
                }
            }
            ExitCode::SUCCESS
        }
    }
}
