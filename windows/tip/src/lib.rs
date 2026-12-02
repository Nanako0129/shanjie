//! shanjie TSF text input processor (docs/spec/windows-tip.md §3.1). Windows only, except the pure modules (`keys`, `candlayout`, `poll`, the line format
//! and event codes of `timing`, the settings-launch creation-flag helpers of `tip`, and the mismatch/digit helpers of `client` and `cand`), which are built everywhere so their unit tests run on Linux and Windows in CI (and macOS locally);
//! the rest is an empty crate elsewhere.
//!
//! The core, in the resident host `shanjie-host.exe` (docs/spec/windows-tip.md §5), decides what a key does; this crate is its thin
//! client: it maps keys in, carries them to the host and back (`client`), applies the answer to the TSF document, draws the candidate window
//! the host's answer describes (`cand`), and ends compositions in time. It links no core and loads no model. R2 (docs/spec/windows-tip.md §3.12): no
//! composition, commit, candidate or key reaches any log, file, `OutputDebugString`, window title or error text; the only file is the numbers-only
//! `timing` file.

pub mod appinfo;
pub mod candlayout;
pub mod cjk_spacing;
pub mod keys;
pub mod langbar;
pub mod leftctx;
pub mod poll;
pub mod privacy_gate;
pub mod shift_tap;

#[cfg_attr(not(windows), allow(dead_code))]
mod cand;
#[cfg_attr(not(windows), allow(dead_code))]
mod client;
#[cfg(windows)]
mod dll;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod doc;
#[cfg(windows)]
mod guard;
#[cfg(windows)]
mod guids;
#[cfg(windows)]
mod modehint;
#[cfg(windows)]
mod pipeio;
#[cfg_attr(not(windows), allow(dead_code))]
mod timing;
#[cfg_attr(not(windows), allow(dead_code))]
mod tip;
#[cfg(windows)]
mod token;
#[cfg(windows)]
mod uielem;

#[cfg(all(windows, test))]
pub(crate) static GDI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(windows, test))]
mod r2_tests;
