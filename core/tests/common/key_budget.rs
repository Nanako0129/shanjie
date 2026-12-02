//! Per-key latency budget for the replay tests.
//!
//! A key must stay under 16 ms at p95 (one 60 Hz frame). The `core` job of .github/workflows/ci.yml runs on a shared
//! GitHub-hosted macOS runner, where the replay sat at the edge after the dictionary-supplement rows came back (#218):
//! 16.05 and 16.22 ms in PR #220's runs, while the release measurement machines read 3.83 ms (MacBook Air M1) and 2.34 ms
//! (M6, Mac18,1) at d0cd20c1 (docs/spec/evaluation.md §7). That job alone sets `SHANJIE_KEY_BUDGET_MS=25`, so there the
//! assertion catches only large regressions. Everything else, the latency gate (.github/workflows/latency-gate.yml) and
//! local runs included, keeps 16 ms.
#![allow(dead_code)] // some test files use it only in release builds

use std::time::Duration;

/// 16 ms, or `SHANJIE_KEY_BUDGET_MS` when it is set to a whole number of milliseconds (a bad value panics).
pub fn key_budget() -> Duration {
    match std::env::var("SHANJIE_KEY_BUDGET_MS") {
        Ok(v) => Duration::from_millis(v.parse().expect("SHANJIE_KEY_BUDGET_MS must be a whole number of milliseconds")),
        Err(_) => Duration::from_millis(16),
    }
}
