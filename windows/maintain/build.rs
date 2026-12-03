// Embeds RT_MANIFEST ID 1 (asInvoker, uiAccess="false", ComCtl v6 6.0.0.0, PerMonitorV2, Win10/11 supportedOS),
// exports `SjMarkReleaseIds` under `release-ids`, sets /DYNAMICBASE /HIGHENTROPYVA /NXCOMPAT, and embeds
// pure-Rust UTF-16LE `VS_VERSION_INFO` into `shanjie-maintain.exe` on MSVC Windows (WIN-W11 S1, S8).
// Never embeds an MSI or reads `SHANJIE_EMBED_MSI`.
#[path = "../proto/src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-env-changed=SHANJIE_PRODUCT_NAME");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shanjie-maintain.manifest");
    println!("cargo:rerun-if-changed=../proto/src/winres.rs");
    println!("cargo:rerun-if-changed=../assets/shanjie.ico");

    let (ver_str, ver_tuple) = winres::env_version();
    println!("cargo:rustc-env=SHANJIE_PKG_VERSION={ver_str}");

    let msvc = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|v| v == "windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc");
    if msvc {
        let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("shanjie-maintain.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED,ID=1");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        println!("cargo:rustc-link-arg-bins=/DYNAMICBASE");
        println!("cargo:rustc-link-arg-bins=/HIGHENTROPYVA");
        println!("cargo:rustc-link-arg-bins=/NXCOMPAT");

        let release_ids = std::env::var_os("CARGO_FEATURE_RELEASE_IDS").is_some();
        if release_ids {
            println!("cargo:rustc-link-arg-bins=/EXPORT:SjMarkReleaseIds");
        }

        let product_name = winres::env_product_name(release_ids);
        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let res = winres::write_version_and_icon_res(
            &out_dir,
            &winres::VersionInfo {
                version: ver_tuple,
                version_str: &ver_str,
                is_dll: false,
                product_name: &product_name,
                file_description: "善解輸入法維護程式",
                internal_name: "shanjie-maintain.exe",
                original_filename: "shanjie-maintain.exe",
                company_name: "善解輸入法",
            },
            include_bytes!("../assets/shanjie.ico"),
        );
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
