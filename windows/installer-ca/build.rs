// AskKeep's TaskDialogIndirect exists only in comctl32 version 6, which a process gets through an activation context. The DLL carries its own
// manifest as resource 2 (ISOLATIONAWARE_MANIFEST_RESOURCE_ID, the id a DLL's activation context is created from) asking for that version;
// AskKeep activates it around the call. Same linker arguments as the installer measurement's C++ probe (`/MANIFEST:EMBED,ID=2` and
// `/manifestdependency`), given to link.exe through cargo.
//
// Also embeds pure-Rust UTF-16LE `VS_VERSION_INFO` unconditionally with `ProductName = "善解輸入法"` (WIN-W9 §1.3, W9-SP-05).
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
        println!("cargo:rustc-cdylib-link-arg=/MANIFEST:EMBED,ID=2");
        println!(
            "cargo:rustc-cdylib-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
        let product_name = winres::env_product_name(true);
        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let res = winres::write_version_res(
            &out_dir,
            &winres::VersionInfo {
                version: ver_tuple,
                version_str: &ver_str,
                is_dll: true,
                product_name: &product_name,
                file_description: "善解輸入法安裝程式動作",
                internal_name: "installer-ca.dll",
                original_filename: "installer-ca.dll",
                company_name: "善解輸入法",
            },
        );
        println!("cargo:rustc-cdylib-link-arg={}", res.display());
    }
}
