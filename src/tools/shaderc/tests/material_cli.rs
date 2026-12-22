use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use resonate_render::material::CookedMaterial;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir() -> std::path::PathBuf {
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "resonate-shaderc-test-{}-{sequence}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn material_subcommand_cooks_rmat_and_reports_json() {
    let dir = temp_dir();
    let source = dir.join("test.rmat");
    let output = dir.join("test.rasset");
    std::fs::write(
        &source,
        r#"
<material name="cli_material" version="1">
  <shader model="surface_unlit" module="cli"/>
  <static name="alpha_mode" value="opaque"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.2 0.4 0.6 1"/>
  </parameters>
</material>
"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_resonate-shaderc"))
        .args(["material"])
        .arg(&source)
        .arg("--out")
        .arg(&output)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "shaderc failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["name"], "cli_material");
    assert_eq!(summary["parameters"], 1);
    assert_eq!(summary["static_features"], 1);
    let cooked = CookedMaterial::read_from_path(&output).unwrap();
    let raw = std::fs::read(&output).unwrap();
    assert_eq!(&raw[0..8], b"RASSET\0\0");
    assert_eq!(
        &raw[24..24 + "resonate.material".len()],
        b"resonate.material"
    );
    assert_eq!(cooked.definition.name, "cli_material");
    assert_eq!(
        cooked.content_hash().unwrap(),
        summary["content_hash"].as_str().unwrap()
    );

    let invalid = dir.join("invalid.rmat");
    let invalid_output = dir.join("invalid.rasset");
    std::fs::write(&invalid, "<material name=\"bad\" version=\"1\"/>").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_resonate-shaderc"))
        .args(["material"])
        .arg(&invalid)
        .arg("--out")
        .arg(&invalid_output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!invalid_output.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
