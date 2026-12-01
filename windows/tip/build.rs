// Embeds pure-Rust UTF-16LE `VS_VERSION_INFO` into `shanjie_tip.dll` on MSVC Windows (WIN-W9 §1.3, W9-SP-05).
#[path = "../proto/src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-env-changed=SHANJIE_PRODUCT_NAME");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../proto/src/winres.rs");

    let (ver_str, ver_tuple) = winres::env_version();
    let msvc = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|v| v == "windows") && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc");
    if msvc {
        let product_name = winres::env_product_name(std::env::var_os("CARGO_FEATURE_RELEASE_IDS").is_some());
        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let res = winres::write_version_res(
            &out_dir,
            &winres::VersionInfo {
                version: ver_tuple,
                version_str: &ver_str,
                is_dll: true,
                product_name: &product_name,
                file_description: "善解輸入法文字服務",
                internal_name: "shanjie_tip.dll",
                original_filename: "shanjie_tip.dll",
                company_name: "善解輸入法",
            },
        );
        println!("cargo:rustc-cdylib-link-arg={}", res.display());
    }
}
