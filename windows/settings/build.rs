// Embeds RT_MANIFEST ID 1 (asInvoker, uiAccess="false", ComCtl v6 6.0.0.0, PerMonitorV2, Win10/11 supportedOS),
// exports CI build markers (`SjMarkReleaseIds`, `SjMarkTiming`, `SjMarkUpdateTest`), and embeds pure-Rust UTF-16LE
// `VS_VERSION_INFO` into `shanjie-settings.exe` on MSVC Windows (WIN-W9 §1.3, §1.6, W9-SP-04, W9-SP-05).
#[path = "../proto/src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-env-changed=SHANJIE_PRODUCT_NAME");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shanjie-settings.manifest");
    println!("cargo:rerun-if-changed=../proto/src/winres.rs");
    println!("cargo:rerun-if-changed=../assets/shanjie.ico");
    if std::env::var_os("CARGO_FEATURE_UPDATE_TEST").is_some() {
        println!("cargo:rerun-if-env-changed=SHANJIE_TEST_UPDATE_URL");
        println!("cargo:rerun-if-env-changed=SHANJIE_TEST_UPDATE_PUBKEY");
    }

    let (ver_str, ver_tuple) = winres::env_version();
    let msvc = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|v| v == "windows") && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc");
    if msvc {
        let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("shanjie-settings.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED,ID=1");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        for (feature, symbol) in [
            ("CARGO_FEATURE_RELEASE_IDS", "SjMarkReleaseIds"),
            ("CARGO_FEATURE_TIMING", "SjMarkTiming"),
            ("CARGO_FEATURE_UPDATE_TEST", "SjMarkUpdateTest"),
        ] {
            if std::env::var_os(feature).is_some() {
                println!("cargo:rustc-link-arg-bins=/EXPORT:{symbol}");
            }
        }
        let product_name = winres::env_product_name(std::env::var_os("CARGO_FEATURE_RELEASE_IDS").is_some());
        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let res = winres::write_version_and_icon_res(
            &out_dir,
            &winres::VersionInfo {
                version: ver_tuple,
                version_str: &ver_str,
                is_dll: false,
                product_name: &product_name,
                file_description: "善解輸入法設定",
                internal_name: "shanjie-settings.exe",
                original_filename: "shanjie-settings.exe",
                company_name: "善解輸入法",
            },
            include_bytes!("../assets/shanjie.ico"),
        );
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
