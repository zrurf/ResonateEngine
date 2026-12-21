use std::process::Command;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_schemac")
}

const CORE: &str = r#"<schema module="cli.core" version="1">
  <struct name="Point">
    <field name="x" type="f32"/>
    <field name="y" type="f32"/>
  </struct>
</schema>"#;

const COMBAT: &str = r#"<schema module="cli.combat" version="1">
  <import module="cli.core" version="1"/>
  <component name="Health" version="1">
    <field name="hp" type="i32" min="0" default="100"/>
    <field name="where" type="cli.core.Point"/>
  </component>
</schema>"#;

#[test]
fn cli_check_lock_and_gen_flow() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::fs::write(path.join("core.rschema"), CORE).unwrap();
    std::fs::write(path.join("combat.rschema"), COMBAT).unwrap();

    let check = Command::new(binary())
        .args(["check", path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1));
    let text = String::from_utf8_lossy(&check.stdout);
    assert!(text.contains("lock.missing"), "{text}");

    let lock = Command::new(binary())
        .args(["lock", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(lock.status.success(), "{:?}", lock);
    assert!(path.join("schemas.lock.json").exists());

    let check = Command::new(binary())
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("schemas ok"));

    let out_dir = path.join("out");
    let generated = Command::new(binary())
        .args([
            "gen",
            path.to_str().unwrap(),
            "--out-dir",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(generated.status.success(), "{:?}", generated);
    assert!(out_dir.join("cli_core.rs").exists());
    assert!(out_dir.join("cli_combat.rs").exists());
    assert!(out_dir.join("CliCombat.g.cs").exists());
    assert!(out_dir.join("cli_combat.schema.json").exists());

    // Same-version shape change fails lock check.
    std::fs::write(
        path.join("combat.rschema"),
        COMBAT.replace("default=\"100\"", "default=\"99\""),
    )
    .unwrap();
    let check = Command::new(binary())
        .args(["check", path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&check.stdout).contains("lock.shape-mismatch"));
}
