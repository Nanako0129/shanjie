// Embeds RT_MANIFEST ID 1 (asInvoker, uiAccess="false", ComCtl v6 6.0.0.0, PerMonitorV2, Win10/11 supportedOS)
// and exports CI build markers (`SjMarkReleaseIds`, `SjMarkTiming`) on MSVC Windows.
fn main() {
    let msvc = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|v| v == "windows") && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc");
    if msvc {
        let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("shanjie-settings.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED,ID=1");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        for (feature, symbol) in [("CARGO_FEATURE_RELEASE_IDS", "SjMarkReleaseIds"), ("CARGO_FEATURE_TIMING", "SjMarkTiming")] {
            if std::env::var_os(feature).is_some() {
                println!("cargo:rustc-link-arg-bins=/EXPORT:{symbol}");
            }
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shanjie-settings.manifest");
}
