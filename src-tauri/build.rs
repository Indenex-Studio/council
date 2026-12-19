fn main() {
    println!("cargo:rustc-check-cfg=cfg(council_t15_fixture)");
    // T12 adds the local council-permissions crate and the routine adapter.
    // A partial installation must fail compilation or keep delegation off.
    println!("cargo:rustc-check-cfg=cfg(council_t12)");
    println!("cargo:rerun-if-changed=permissions/Cargo.toml");
    if std::path::Path::new("permissions/Cargo.toml").is_file() {
        println!("cargo:rustc-cfg=council_t12");
    }
    tauri_build::build()
}
