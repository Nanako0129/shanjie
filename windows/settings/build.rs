// Tracks build-time environment variables for `shanjie-settings` (`staticlib` + `rlib`).
// The C++/WinRT `.vcxproj` embeds the manifest, icon, `VS_VERSION_INFO`, and `/EXPORT:SjMark*` markers.

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-env-changed=SHANJIE_PRODUCT_NAME");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_UPDATE_TEST").is_some() {
        println!("cargo:rerun-if-env-changed=SHANJIE_TEST_UPDATE_URL");
        println!("cargo:rerun-if-env-changed=SHANJIE_TEST_UPDATE_PUBKEY");
    }
}
