// Reads and strictly validates `SHANJIE_VERSION` (default `"0.0.0"`) and generates `$OUT_DIR/version.rs`
// so `shanjie_win_proto::APP_VERSION` carries the build version (WIN-W9 §1.3).
#[path = "src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-env-changed=SHANJIE_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/winres.rs");

    let (text, (major, minor, patch)) = winres::env_version();
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let generated = format!(
        "/// Build version parsed from `SHANJIE_VERSION` (defaults to `0.0.0`).\n\
         pub const APP_VERSION_TUPLE: (u16, u16, u16) = ({major}, {minor}, {patch});\n\
         /// Build version string parsed from `SHANJIE_VERSION` (defaults to `\"0.0.0\"`).\n\
         pub const APP_VERSION_STR: &str = \"{text}\";\n\
         /// Combined numeric tuple and string version of this build.\n\
         pub const APP_VERSION: AppVersion = AppVersion {{ major: {major}, minor: {minor}, patch: {patch}, text: \"{text}\" }};\n"
    );
    std::fs::write(out_dir.join("version.rs"), generated).expect("write version.rs");
}
