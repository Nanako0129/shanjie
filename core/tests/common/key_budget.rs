//! Per-key latency budget for the replay tests.
//!
//! On a developer machine a key must stay under 16 ms at p95 (one 60 Hz frame). GitHub-hosted macOS runners are shared
//! and noisy: after the dictionary-supplement rows came back (#218) the same replay measured 16.05 and 16.22 ms there
//! while the measurement machines read 3.83 ms (MacBook Air M1) and 2.34 ms (M6). Release speed figures come from those
//! machines (docs/spec/evaluation.md §7), so on CI the assertion only guards against large regressions.
use std::time::Duration;

/// 16 ms locally; 25 ms when `GITHUB_ACTIONS` is set.
pub fn key_budget() -> Duration {
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        Duration::from_millis(25)
    } else {
        Duration::from_millis(16)
    }
}
