use std::process::{Command, Output};

use resonate_assets::{RASSET_HEADER_LEN, decode_rasset};
use resonate_render::material::{COOKED_MATERIAL_KIND, CookedMaterial};
use resonate_render::shader::{
    COOKED_SHADER_KIND, CookedShader, ShaderCompileError, SlangCompiler,
};

const MATERIAL: &str = r#"
<material name="cook_cli_material" version="1">
  <shader model="surface_unlit" module="cook_cli"/>
  <static name="alpha_mode" value="opaque"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.2 0.4 0.6 1"/>
  </parameters>
</material>
"#;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_resonate-cook"))
        .args(args)
        .output()
        .expect("run resonate-cook")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn material_cli_writes_deterministic_rasset_and_json_summary() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("test.rmat");
    let first = temp.path().join("first.rasset");
    let second = temp.path().join("second.rasset");
    std::fs::write(&source, MATERIAL).unwrap();

    let output = run(&[
        "material",
        &source.display().to_string(),
        "--out",
        &first.display().to_string(),
        "--job-id",
        "material",
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["job_id"], "material");
    assert_eq!(summary["kind_id"], COOKED_MATERIAL_KIND);
    assert_eq!(summary["format_id"], COOKED_MATERIAL_KIND);
    assert_eq!(summary["format_version"], 1);
    assert_eq!(summary["name"], "cook_cli_material");
    let bytes = std::fs::read(&first).unwrap();
    assert_eq!(&bytes[..8], b"RASSET\0\0");
    assert_eq!(
        u64::from_le_bytes(bytes[88..96].try_into().unwrap()) as usize,
        bytes.len() - RASSET_HEADER_LEN
    );
    assert_eq!(summary["size"].as_u64().unwrap() as usize, bytes.len());
    assert_eq!(
        summary["content_hash"].as_str().unwrap(),
        blake3::hash(&bytes).to_hex().to_string()
    );
    let view = decode_rasset(&bytes).unwrap();
    assert_eq!(view.format_id, COOKED_MATERIAL_KIND);
    assert_eq!(view.format_version, 1);
    assert_eq!(
        CookedMaterial::from_bytes(&bytes).unwrap().definition.name,
        "cook_cli_material"
    );

    let output = run(&[
        "material",
        &source.display().to_string(),
        "--out",
        &second.display().to_string(),
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(bytes, std::fs::read(&second).unwrap());
}

#[test]
fn events_mode_emits_protocol_and_failed_cook_preserves_existing_output() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("test.rmat");
    let out = temp.path().join("nested/test.rasset");
    std::fs::write(&source, MATERIAL).unwrap();

    let output = run(&[
        "material",
        &source.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--job-id",
        "material",
        "--output-relative",
        "nested/test.rasset",
        "--asset-uri",
        "artifact://assets/material",
        "--plan-id",
        "plan-1",
        "--task-id",
        "material",
        "--events",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let events: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events[0]["type"], "started");
    assert_eq!(events[0]["protocol"], 1);
    assert!(events.iter().any(|event| event["type"] == "progress"));
    let artifact = events
        .iter()
        .find(|event| event["type"] == "artifact")
        .unwrap();
    assert_eq!(artifact["artifact"]["uri"], "artifact://assets/material");
    assert_eq!(artifact["artifact"]["relativePath"], "nested/test.rasset");
    let result = events.last().unwrap();
    assert_eq!(result["type"], "result");
    assert_eq!(result["succeeded"], true);
    assert_eq!(result["exitCode"], 0);
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(
        artifact["artifact"]["size"].as_u64().unwrap() as usize,
        bytes.len()
    );

    let invalid = temp.path().join("invalid.rmat");
    std::fs::write(&invalid, "<material name=\"bad\" version=\"1\"/>").unwrap();
    let output = run(&[
        "material",
        &invalid.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--events",
    ]);
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    let events: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let diagnostic = events
        .iter()
        .find(|event| event["type"] == "diagnostic")
        .unwrap();
    assert_eq!(diagnostic["diagnostic"]["severity"], "error");
    let result = events.last().unwrap();
    assert_eq!(result["type"], "result");
    assert_eq!(result["succeeded"], false);
    assert_eq!(result["exitCode"], 1);
}

#[test]
fn verify_checks_shell_kind_and_version() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("test.rmat");
    let out = temp.path().join("test.rasset");
    std::fs::write(&source, MATERIAL).unwrap();
    let output = run(&[
        "material",
        &source.display().to_string(),
        "--out",
        &out.display().to_string(),
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));

    let output = run(&[
        "verify",
        &out.display().to_string(),
        "--format",
        COOKED_MATERIAL_KIND,
        "--format-version",
        "1",
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["format_id"], COOKED_MATERIAL_KIND);

    let output = run(&[
        "verify",
        &out.display().to_string(),
        "--format",
        COOKED_SHADER_KIND,
    ]);
    assert!(!output.status.success());
}

#[test]
fn shader_cli_writes_rasset_when_slangc_is_available() {
    match SlangCompiler::discover() {
        Ok(_) => {}
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping shader cook test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    }
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("smoke.slang");
    let out = temp.path().join("smoke_vs.rasset");
    std::fs::write(
        &source,
        r#"
struct VSOutput { float4 position : SV_Position; };

[shader("vertex")]
VSOutput vsMain(uint vertexId : SV_VertexID)
{
    float2 positions[3] = {
        float2(-0.5, -0.5),
        float2(0.5, -0.5),
        float2(0.0, 0.5)
    };
    VSOutput output;
    output.position = float4(positions[vertexId], 0.0, 1.0);
    return output;
}
"#,
    )
    .unwrap();
    let output = run(&[
        "shader",
        &source.display().to_string(),
        "--module",
        "smoke",
        "--entry",
        "vsMain",
        "--stage",
        "vertex",
        "--out",
        &out.display().to_string(),
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["kind_id"], COOKED_SHADER_KIND);
    assert_eq!(summary["stage"], "vertex");
    let bytes = std::fs::read(&out).unwrap();
    let view = decode_rasset(&bytes).unwrap();
    assert_eq!(view.format_id, COOKED_SHADER_KIND);
    assert_eq!(view.format_version, 1);
    let shader = CookedShader::read_from_path(&out).unwrap();
    assert_eq!(shader.module, "smoke");
    assert_eq!(shader.entry_point, "vsMain");
}

#[test]
fn mesh_cli_writes_raw_mesh_rasset_and_metadata_events() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("triangle.mesh.json");
    let out = temp.path().join("triangle.rasset");
    std::fs::write(
        &source,
        r#"{
          "vertices": [
            {"position": [0, 0, 0], "normal": [0, 0, 1], "uv": [0, 0]},
            {"position": [1, 0, 0], "normal": [0, 0, 1], "uv": [1, 0]},
            {"position": [0, 1, 0], "normal": [0, 0, 1], "uv": [0, 1]}
          ],
          "indices": [0, 1, 2]
        }"#,
    )
    .unwrap();
    let output = run(&[
        "mesh",
        &source.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--job-id",
        "triangle",
        "--events",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let events: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let artifact = events
        .iter()
        .find(|event| event["type"] == "artifact")
        .unwrap();
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(
        artifact["artifact"]["kindId"],
        resonate_render::mesh::COOKED_MESH_KIND
    );
    assert_eq!(
        artifact["artifact"]["formatId"],
        resonate_render::mesh::COOKED_MESH_FORMAT
    );
    assert_eq!(artifact["artifact"]["formatVersion"], 1);
    assert_eq!(
        artifact["artifact"]["contentBlake3"].as_str().unwrap(),
        blake3::hash(&bytes).to_hex().to_string()
    );
    let mesh = resonate_render::mesh::RawMesh::from_bytes(&bytes).unwrap();
    assert_eq!(mesh.vertex_count(), 3);
    assert_eq!(mesh.triangle_count(), 1);
}

#[test]
fn catalog_cli_encodes_binary_catalog_with_checksum() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("catalog.json");
    let out = temp.path().join("custom-catalog.rscat");
    let chunk = blake3::hash(b"payload bytes").to_hex().to_string();
    let description = serde_json::json!({
        "generation": 3,
        "compatibility": {
            "format_version": 1,
            "engine_version": "0.1.0",
            "target_platform": "android-arm64"
        },
        "records": [{
            "id": 42u64,
            "kind": "resonate.mesh",
            "format": "resonate.mesh.raw",
            "format_version": 1,
            "size_hint": 160,
            "chunks": [chunk],
            "dependencies": [{"asset_id": 7u64, "kind": "strong"}]
        }]
    });
    std::fs::write(&input, serde_json::to_vec(&description).unwrap()).unwrap();
    let output = run(&[
        "catalog",
        "--input",
        &input.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["records"], 1);
    assert_eq!(summary["generation"], 3);
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[..8], b"RSCAT\0\0\0");
    assert_eq!(
        summary["file_blake3"].as_str().unwrap(),
        blake3::hash(&bytes).to_hex().to_string()
    );
    let file = resonate_assets::CatalogFile::read_from_path(&out).unwrap();
    assert_eq!(file.generation, 3);
    assert_eq!(file.records.len(), 1);
    assert_eq!(file.records[0].id.0, 42);
    assert_eq!(file.records[0].dependencies[0].asset_id.0, 7);

    let bad_input = temp.path().join("bad.json");
    std::fs::write(
        &bad_input,
        r#"{"records":[{"id":1,"kind":"INVALID","format_version":1,"chunks":[]}]}"#,
    )
    .unwrap();
    let output = run(&[
        "catalog",
        "--input",
        &bad_input.display().to_string(),
        "--out",
        &out.display().to_string(),
    ]);
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
}

fn sample_png() -> Vec<u8> {
    const HEX: &str = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082";
    (0..HEX.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
        .collect()
}

#[test]
fn png_cli_publishes_self_describing_container_without_rasset_shell() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("pixel.png");
    let out = temp.path().join("pixel.png");
    let bytes = sample_png();
    std::fs::write(&source, &bytes).unwrap();
    let output = run(&[
        "png",
        &source.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--job-id",
        "pixel",
        "--events",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let events: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let artifact = events
        .iter()
        .find(|event| event["type"] == "artifact")
        .unwrap();
    assert_eq!(
        artifact["artifact"]["kindId"],
        resonate_render::image::COOKED_PNG_KIND
    );
    assert_eq!(
        artifact["artifact"]["formatId"],
        resonate_render::image::COOKED_PNG_FORMAT
    );
    assert_eq!(artifact["artifact"]["container"], "self-describing");
    assert_eq!(
        artifact["artifact"]["contentBlake3"].as_str().unwrap(),
        blake3::hash(&bytes).to_hex().to_string()
    );
    assert_eq!(std::fs::read(&out).unwrap(), bytes);

    let output = run(&[
        "verify",
        &out.display().to_string(),
        "--format",
        resonate_render::image::COOKED_PNG_FORMAT,
        "--container",
        "self-describing",
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["container"], "self-describing");
    assert_eq!(
        summary["format_id"],
        resonate_render::image::COOKED_PNG_FORMAT
    );
    assert_eq!(summary["payload_size"], bytes.len());

    let output = run(&[
        "verify",
        &out.display().to_string(),
        "--format",
        resonate_render::image::COOKED_PNG_FORMAT,
    ]);
    assert!(!output.status.success());

    let mut corrupt = bytes.clone();
    corrupt[22] ^= 0xFF;
    let bad_source = temp.path().join("corrupt.png");
    std::fs::write(&bad_source, corrupt).unwrap();
    let output = run(&[
        "png",
        &bad_source.display().to_string(),
        "--out",
        &out.display().to_string(),
    ]);
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
}

#[test]
fn texture_cli_cooks_relative_pixel_file_into_rasset() {
    use resonate_render::texture::{
        COOKED_TEXTURE_KIND, COOKED_TEXTURE_RAW_FORMAT, RawTexture, RawTextureFormat,
    };

    let temp = tempfile::tempdir().unwrap();
    let pixels = [
        255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    std::fs::write(temp.path().join("pixels.rgba"), pixels).unwrap();
    let source = temp.path().join("sample.texture.json");
    std::fs::write(
        &source,
        r#"{"width":2,"height":2,"format":"rgba8unorm","pixels":"pixels.rgba"}"#,
    )
    .unwrap();
    let out = temp.path().join("sample.rasset");
    let output = run(&[
        "texture",
        &source.display().to_string(),
        "--out",
        &out.display().to_string(),
        "--job-id",
        "texture",
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["job_id"], "texture");
    assert_eq!(summary["kind_id"], COOKED_TEXTURE_KIND);
    assert_eq!(summary["format_id"], COOKED_TEXTURE_RAW_FORMAT);
    assert_eq!(summary["format_version"], 1);
    assert_eq!(summary["width"], 2);
    assert_eq!(summary["height"], 2);
    assert_eq!(summary["format"], "rgba8unorm");
    assert_eq!(summary["pixel_bytes"], 16);
    let bytes = std::fs::read(&out).unwrap();
    let decoded = RawTexture::from_bytes(&bytes).unwrap();
    assert_eq!(
        decoded,
        RawTexture::new(2, 2, RawTextureFormat::Rgba8Unorm, pixels.to_vec()).unwrap()
    );

    let output = run(&[
        "verify",
        &out.display().to_string(),
        "--format",
        COOKED_TEXTURE_RAW_FORMAT,
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let verified: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(verified["succeeded"], true);
    assert_eq!(verified["format_id"], COOKED_TEXTURE_RAW_FORMAT);
    assert_eq!(verified["format_version"], 1);
}

#[test]
fn blob_pack_cli_packs_and_reuses_offset_indexed_chunks() {
    use resonate_assets::{BlobStore, ContentHash};

    let temp = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    let mut expected = Vec::new();
    for (name, payload) in [
        ("first.bin", b"first chunk".as_slice()),
        ("second.bin", b"second chunk".as_slice()),
        ("duplicate.bin", b"first chunk".as_slice()),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, payload).unwrap();
        files.push(serde_json::json!({
            "path": path.display().to_string(),
            "hash": blake3::hash(payload).to_hex().to_string(),
        }));
        expected.push((ContentHash::hash(payload), payload.to_vec()));
    }
    let input = temp.path().join("pack.json");
    std::fs::write(
        &input,
        serde_json::to_vec(&serde_json::json!({ "files": files })).unwrap(),
    )
    .unwrap();
    let content = temp.path().join("content");
    let output = run(&[
        "blob-pack",
        "--input",
        &input.display().to_string(),
        "--content",
        &content.display().to_string(),
        "--max-blob-bytes",
        "1024",
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert_eq!(summary["files"], 3);
    assert_eq!(summary["chunks_added"], 2);
    assert_eq!(summary["chunks_reused"], 1);
    assert_eq!(summary["blob_count"], 1);

    let store = BlobStore::open(&content).unwrap();
    let first_location = store.chunk_location(&expected[0].0).unwrap();
    let second_location = store.chunk_location(&expected[1].0).unwrap();
    assert_eq!(first_location.blob, second_location.blob);
    assert_ne!(first_location.offset, second_location.offset);
    assert!(first_location.offset.is_multiple_of(16));
    assert_eq!(store.read_chunk(&expected[0].0).unwrap(), expected[0].1);
    assert_eq!(store.read_chunk(&expected[1].0).unwrap(), expected[1].1);
    assert_eq!(std::fs::read_dir(store.blobs_dir()).unwrap().count(), 1);

    let output = run(&[
        "blob-pack",
        "--input",
        &input.display().to_string(),
        "--content",
        &content.display().to_string(),
        "--json",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let cached: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cached["chunks_added"], 0);
    assert_eq!(cached["chunks_reused"], 3);
    assert_eq!(cached["blob_count"], 0);

    let bad_input = temp.path().join("bad-pack.json");
    let bad_hash = "00".repeat(32);
    std::fs::write(
        &bad_input,
        serde_json::to_vec(&serde_json::json!({
            "files": [{ "path": temp.path().join("first.bin").display().to_string(), "hash": bad_hash }]
        }))
        .unwrap(),
    )
    .unwrap();
    let output = run(&[
        "blob-pack",
        "--input",
        &bad_input.display().to_string(),
        "--content",
        &content.display().to_string(),
    ]);
    assert!(!output.status.success());
}
