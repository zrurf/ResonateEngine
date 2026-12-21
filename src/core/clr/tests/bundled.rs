use std::path::{Path, PathBuf};
use std::process::Command;

use resonate_clr::{CoreClrHost, CoreClrHostConfig, HostFxrSource};

const TYPE_NAME: &str = "Resonate.GameAssembly.NativeExports, Resonate.GameAssembly";

fn current_rid() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("win-x64"),
        ("windows", "aarch64") => Some("win-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "x86_64") => Some("osx-x64"),
        ("macos", "aarch64") => Some("osx-arm64"),
        _ => None,
    }
}

fn publish_self_contained(project: &Path, output_dir: &Path) -> bool {
    let Some(rid) = current_rid() else {
        return false;
    };
    let output = Command::new("dotnet")
        .args([
            "publish",
            project.to_str().unwrap(),
            "-c",
            "Debug",
            "-r",
            rid,
            "--self-contained",
            "true",
            "-o",
            output_dir.to_str().unwrap(),
            "--nologo",
        ])
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output();
    match output {
        Ok(result) if result.status.success() => {
            output_dir
                .join("Resonate.GameAssembly.runtimeconfig.json")
                .is_file()
                && output_dir.join("Resonate.GameAssembly.dll").is_file()
                && output_dir
                    .join(resonate_platform::native_library_filename("hostfxr"))
                    .is_file()
        }
        Ok(result) => {
            eprintln!(
                "skipping bundled CoreCLR test: self-contained publish failed\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            false
        }
        Err(error) => {
            eprintln!("skipping bundled CoreCLR test: failed to launch dotnet: {error}");
            false
        }
    }
}

#[test]
fn loads_app_local_bundled_runtime_and_calls_callback() {
    if Command::new("dotnet").arg("--version").output().is_err() {
        eprintln!("skipping bundled CoreCLR test: dotnet SDK not found");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let publish_dir: PathBuf = temp.path().join("app");
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let project = repo_root.join("src/sdk/samples/game-assembly/Resonate.GameAssembly.csproj");
    if !publish_self_contained(&project, &publish_dir) {
        return;
    }

    let runtime_config = publish_dir.join("Resonate.GameAssembly.runtimeconfig.json");
    let expected_hostfxr = publish_dir.join(resonate_platform::native_library_filename("hostfxr"));
    let config = CoreClrHostConfig::bundled(&runtime_config, &publish_dir);
    let (resolved, source) = config.resolve_hostfxr().unwrap();
    assert_eq!(source, HostFxrSource::Bundled);
    assert_eq!(resolved, expected_hostfxr);

    let host = CoreClrHost::initialize_with_config(&config)
        .expect("bundled CoreCLR initialization failed");
    assert_eq!(host.source(), HostFxrSource::Bundled);
    assert_eq!(host.hostfxr_path(), expected_hostfxr.as_path());
    let assembly = publish_dir.join("Resonate.GameAssembly.dll");
    let add: extern "C" fn(i32, i32) -> i32 = unsafe {
        host.bind_unmanaged(&assembly, TYPE_NAME, "ResonateAdd")
            .expect("failed to bind ResonateAdd from bundled assembly")
    };
    assert_eq!(add(7, 8), 15);
}
