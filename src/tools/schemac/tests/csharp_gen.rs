use std::path::PathBuf;
use std::process::Command;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_schemac")
}

const CORE: &str = r#"<schema module="cli.core" version="1">
  <struct name="Point">
    <field name="x" type="f32"/>
    <field name="y" type="f32"/>
  </struct>
  <struct name="TransformRef">
    <field name="position" type="vec3"/>
    <field name="rotation" type="quat"/>
    <field name="scale" type="vec3"/>
    <field name="matrix" type="mat4"/>
    <field name="parent" type="entity" optional="true"/>
  </struct>
</schema>"#;

const COMBAT: &str = r#"<schema module="cli.combat" version="1">
  <import module="cli.core" version="1"/>
  <component name="Health" version="1">
    <field name="hp" type="i32" min="0" default="100"/>
    <field name="where" type="cli.core.Point"/>
    <field name="target" type="entity" optional="true"/>
  </component>
  <component name="Motion" version="1">
    <field name="transform" type="cli.core.TransformRef"/>
    <field name="samples" type="f32[3]"/>
  </component>
</schema>"#;

#[test]
fn generated_csharp_compiles_and_layout_verifies_against_contracts() {
    if Command::new("dotnet").arg("--version").output().is_err() {
        eprintln!("skipping generated C# compile test: dotnet SDK not found");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let schema_dir = temp.path().join("schemas");
    let gen_dir = temp.path().join("gen");
    std::fs::create_dir_all(&schema_dir).unwrap();
    std::fs::write(schema_dir.join("core.rschema"), CORE).unwrap();
    std::fs::write(schema_dir.join("combat.rschema"), COMBAT).unwrap();

    let generate = Command::new(binary())
        .args([
            "gen",
            schema_dir.to_str().unwrap(),
            "--lang",
            "csharp",
            "--out-dir",
            gen_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(generate.status.success(), "{generate:?}");
    assert!(gen_dir.join("CliCombat.g.cs").exists());
    assert!(gen_dir.join("CliCore.g.cs").exists());

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let contracts = manifest_dir
        .join("../../sdk/contracts/Resonate.Contracts.csproj")
        .canonicalize()
        .unwrap();
    let project_dir = temp.path().join("smoke");
    std::fs::create_dir_all(&project_dir).unwrap();
    for file in ["CliCombat.g.cs", "CliCore.g.cs"] {
        std::fs::copy(gen_dir.join(file), project_dir.join(file)).unwrap();
    }
    std::fs::write(
        project_dir.join("Program.cs"),
        r#"using Resonate.Math;
using Resonate.Schemas.Cli.Combat;
using Resonate.Schemas.Cli.Core;

HealthLayout.Verify();
MotionLayout.Verify();
PointLayout.Verify();
TransformRefLayout.Verify();
var target = Resonate.Contracts.Optional<Resonate.Contracts.EntityHandle>.Some(
    new Resonate.Contracts.EntityHandle(3, 1));
if (!target.IsPresent || target.Value.Index != 3)
{
    throw new System.Exception("optional handle failed");
}
var motion = new Motion();
motion.samples[0] = 1.0f;
motion.samples[1] = 2.0f;
motion.samples[2] = 3.0f;
if (motion.samples[2] != 3.0f)
{
    throw new System.Exception("inline array failed");
}
System.Console.WriteLine("ok");
"#,
    )
    .unwrap();
    let contracts_display = contracts.to_string_lossy();
    let contracts_path = contracts_display
        .strip_prefix("\\\\?\\")
        .unwrap_or(&contracts_display);
    std::fs::write(
        project_dir.join("Smoke.csproj"),
        format!(
            r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net11.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
    <TreatWarningsAsErrors>true</TreatWarningsAsErrors>
    <EnableDefaultCompileItems>false</EnableDefaultCompileItems>
  </PropertyGroup>
  <ItemGroup>
    <Compile Include="*.cs" />
    <ProjectReference Include="{contracts_path}" />
  </ItemGroup>
</Project>
"#
        ),
    )
    .unwrap();

    let output = Command::new("dotnet")
        .args([
            "run",
            "--project",
            project_dir.join("Smoke.csproj").to_str().unwrap(),
            "--nologo",
        ])
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "dotnet run failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("ok"),
        "unexpected stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}
