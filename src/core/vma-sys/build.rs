use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .expect("workspace root must exist")
        .to_path_buf();
    let third_party = root.join(".build").join("third_party");
    let vma_include = third_party.join("vma").join("v3.5.0").join("include");
    let vk_include = third_party
        .join("vulkan_headers")
        .join("vulkan-sdk-1.4.370.0")
        .join("include");
    for path in [&vma_include, &vk_include] {
        if !path.join("vulkan").exists() && !path.join("vk_mem_alloc.h").exists() {
            panic!(
                "missing pinned third-party source at {}; run `resonate-builder deps fetch` first",
                path.display()
            );
        }
    }
    let header = vma_include.join("vk_mem_alloc.h");
    if !header.exists() {
        panic!(
            "missing VMA header at {}; run `resonate-builder deps fetch` first",
            header.display()
        );
    }
    let vulkan_header = vk_include.join("vulkan").join("vulkan.h");
    if !vulkan_header.exists() {
        panic!(
            "missing Vulkan headers at {}; run `resonate-builder deps fetch` first",
            vulkan_header.display()
        );
    }

    let mut cxx_build = cxx_build::bridge("src/lib.rs");
    cxx_build
        .include("src")
        .include(&vma_include)
        .include(&vk_include)
        .flag_if_supported("-std=c++17")
        .flag_if_supported("/std:c++17");
    cxx_build.compile("resonate-vma-sys-cxx");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cxx_include = out_dir.join("cxxbridge").join("include");
    let mut cc = cc::Build::new();
    cc.cpp(true)
        .include("src")
        .include(&cxx_include)
        .include(&vma_include)
        .include(&vk_include)
        .file("src/vma_bridge.cpp")
        .flag_if_supported("-std=c++17")
        .flag_if_supported("/std:c++17")
        .compile("resonate-vma-sys-bridge");

    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=src/vma_bridge.h");
    println!("cargo:rerun-if-changed=src/vma_bridge.cpp");
    println!("cargo:rerun-if-changed={}", header.display());
}
