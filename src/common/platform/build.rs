fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    println!("cargo:rerun-if-changed=src/android_jni_shim.c");
    cc::Build::new()
        .file("src/android_jni_shim.c")
        .warnings(true)
        .compile("resonate_android_jni_shim");
    println!("cargo:rustc-link-lib=android");
    println!("cargo:rustc-link-lib=log");
}
