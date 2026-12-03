// Embeds RT_MANIFEST ID 1 (asInvoker, uiAccess="false", ComCtl v6 6.0.0.0, PerMonitorV2, Win10/11 supportedOS),
// pure-Rust UTF-16LE `VS_VERSION_INFO`, and (when SHANJIE_EMBED_MSI is supplied — MANDATORY under
// `cfg(windows) && release-ids`) the raw MSI payload into `RT_RCDATA` ID 101 plus compile-time
// `EMBEDDED_MSI_SHA256` (WIN-W11 S1, S2, S8, S9).
#[path = "../proto/src/winres.rs"]
mod winres;
#[path = "../setup-ui/src/sha256.rs"]
mod sha256;
#[path = "src/res_embed.rs"]
mod res_embed;

fn write_hash_rs(out_dir: &std::path::Path, hash: Option<[u8; 32]>) {
    let content = match hash {
        Some(h) => {
            let mut arr = String::new();
            for (i, b) in h.iter().enumerate() {
                if i > 0 {
                    arr.push_str(", ");
                }
                arr.push_str(&format!("0x{b:02X}"));
            }
            format!("pub const EMBEDDED_MSI_SHA256: Option<[u8; 32]> = Some([{arr}]);\n")
        }
        None => "pub const EMBEDDED_MSI_SHA256: Option<[u8; 32]> = None;\n".to_owned(),
    };
    std::fs::write(out_dir.join("embedded_msi_hash.rs"), content).expect("write embedded_msi_hash.rs");
}

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-env-changed=SHANJIE_PRODUCT_NAME");
    println!("cargo:rerun-if-env-changed=SHANJIE_EMBED_MSI");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shanjie-setup.manifest");
    println!("cargo:rerun-if-changed=../proto/src/winres.rs");
    println!("cargo:rerun-if-changed=../assets/shanjie.ico");
    println!("cargo:rerun-if-changed=../setup-ui/src/sha256.rs");
    println!("cargo:rerun-if-changed=src/res_embed.rs");

    let (ver_str, ver_tuple) = winres::env_version();
    println!("cargo:rustc-env=SHANJIE_PKG_VERSION={ver_str}");

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let target_windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|v| v == "windows");
    let target_msvc = target_windows && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc");
    let release_ids = std::env::var_os("CARGO_FEATURE_RELEASE_IDS").is_some();
    let test_fail = std::env::var_os("CARGO_FEATURE_TEST_FAIL").is_some();

    let embed_path = std::env::var_os("SHANJIE_EMBED_MSI").filter(|v| !v.is_empty());

    // Fail closed on Windows release-ids builds if SHANJIE_EMBED_MSI is unset/missing/invalid (S9).
    if target_windows && release_ids && embed_path.is_none() {
        panic!("SHANJIE_EMBED_MSI must be set to a valid signed .msi file when building shanjie-setup with --features release-ids on Windows");
    }

    let msi_bytes_and_hash = if target_windows {
        if let Some(ref p) = embed_path {
            let path = std::path::PathBuf::from(p);
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("failed to read SHANJIE_EMBED_MSI '{}': {e}", path.display()));
            res_embed::validate_msi_bytes(&bytes)
                .unwrap_or_else(|msg| panic!("invalid SHANJIE_EMBED_MSI '{}': {msg}", path.display()));
            let hash = sha256::digest(&bytes);
            Some((bytes, hash))
        } else {
            None
        }
    } else {
        None
    };

    write_hash_rs(&out_dir, msi_bytes_and_hash.as_ref().map(|(_, h)| *h));

    if target_msvc {
        let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("shanjie-setup.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED,ID=1");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        println!("cargo:rustc-link-arg-bins=/DYNAMICBASE");
        println!("cargo:rustc-link-arg-bins=/HIGHENTROPYVA");
        println!("cargo:rustc-link-arg-bins=/NXCOMPAT");

        if release_ids {
            println!("cargo:rustc-link-arg-bins=/EXPORT:SjMarkReleaseIds");
        }
        if test_fail {
            println!("cargo:rustc-link-arg-bins=/EXPORT:SjMarkTestFail");
        }

        let product_name = winres::env_product_name(release_ids);
        let mut res_bytes = winres::build_version_and_icon_res(
            &winres::VersionInfo {
                version: ver_tuple,
                version_str: &ver_str,
                is_dll: false,
                product_name: &product_name,
                file_description: "善解輸入法安裝程式",
                internal_name: "shanjie-setup.exe",
                original_filename: "shanjie-setup.exe",
                company_name: "善解輸入法",
            },
            include_bytes!("../assets/shanjie.ico"),
        );
        if let Some((msi_bytes, _)) = msi_bytes_and_hash {
            res_embed::append_rcdata(&mut res_bytes, res_embed::EMBEDDED_MSI_RES_ID, &msi_bytes);
        }
        let res_path = out_dir.join("setup.res");
        std::fs::write(&res_path, res_bytes).expect("write setup.res");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
