//! Portable MSI External UI progress state machine, `FilesInUse` self-filter, and R2-safe error formatter (WIN-W11 S6).
//!
//! Every arithmetic operation is overflow-safe and guards against `MSI_NULL_INTEGER` (`i32::MIN`),
//! zero totals, negative ticks, and malformed records so an External UI callback can never panic.

/// Windows Installer sentinel for an absent integer record field (`0x80000000` = `i32::MIN`).
pub const MSI_NULL_INTEGER: i32 = i32::MIN;

/// High-level operation being driven by the installer or maintenance executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    Install,
    Upgrade,
    Repair,
    Uninstall,
}

impl OperationKind {
    pub const fn progress_heading(self) -> &'static str {
        match self {
            Self::Install => "正在安裝",
            Self::Upgrade => "正在更新",
            Self::Repair => "正在修復",
            Self::Uninstall => "正在解除安裝",
        }
    }

    pub const fn progress_status(self, is_rollback: bool) -> &'static str {
        if is_rollback {
            return "正在還原…";
        }
        match self {
            Self::Install => "正在安裝檔案與登錄輸入法…",
            Self::Upgrade => "正在更新檔案與輸入法…",
            Self::Repair => "正在修復檔案與登錄項目…",
            Self::Uninstall => "正在移除檔案與登錄項目…",
        }
    }

    pub const fn finish_heading(self) -> &'static str {
        match self {
            Self::Install | Self::Upgrade => "✓ 已經裝好了",
            Self::Repair => "✓ 已完成修復",
            Self::Uninstall => "✓ 已解除安裝",
        }
    }

    pub const fn error_heading(self) -> &'static str {
        match self {
            Self::Install | Self::Upgrade => "沒有裝好",
            Self::Repair | Self::Uninstall => "操作未完成",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Install => "安裝",
            Self::Upgrade => "更新",
            Self::Repair => "修復",
            Self::Uninstall => "解除安裝",
        }
    }
}

/// Safe progress state for `INSTALLMESSAGE_PROGRESS` records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgressState {
    pub total: u64,
    pub completed: u64,
    pub forward: bool,
    pub action_data_enabled: bool,
    pub action_data_step: u64,
    pub determinate: bool,
}

impl ProgressState {
    pub const fn new() -> Self {
        Self {
            total: 0,
            completed: 0,
            forward: true,
            action_data_enabled: false,
            action_data_step: 0,
            determinate: false,
        }
    }

    /// Processes a 4-field `INSTALLMESSAGE_PROGRESS` record (`field1..=field4`).
    ///
    /// - `field1 == 0`: Reset progress bar (`field2 = total`, `field3 = 0 forward / 1 backward`, `field4 = 0 execution / 1 script`).
    /// - `field1 == 1`: ActionInfo (`field2 = ticks per ActionData`, `field3 = 1 enable / 0 disable`).
    /// - `field1 == 2`: ProgressReport (`field2 = increment ticks`).
    /// - `field1 == 3`: Extend total (`field2 = additional ticks`).
    pub fn on_progress_record(&mut self, f1: i32, f2: i32, f3: i32, f4: i32) {
        if f1 == MSI_NULL_INTEGER {
            return;
        }
        match f1 {
            0 => {
                // Reset progress bar.
                let total = positive_ticks(f2);
                self.total = total;
                self.forward = f3 != 1;
                self.completed = if self.forward { 0 } else { total };
                self.action_data_enabled = false;
                self.action_data_step = 0;
                // f4 == 0: execution phase; f4 == 1: script generation phase.
                // Both can report determinate progress when total > 0.
                let _ = f4;
                self.determinate = total > 0;
            }
            1 => {
                // ActionInfo: enable/disable per-ActionData increments.
                if f3 == 1 {
                    let step = positive_ticks(f2);
                    self.action_data_step = step;
                    self.action_data_enabled = step > 0;
                } else {
                    self.action_data_enabled = false;
                    self.action_data_step = 0;
                }
            }
            2 => {
                // ProgressReport: advance ticks.
                let delta = positive_ticks(f2);
                self.advance(delta);
            }
            3 => {
                // Extend progress bar total.
                let extra = positive_ticks(f2);
                self.total = self.total.saturating_add(extra);
                if self.total > 0 {
                    self.determinate = true;
                }
            }
            _ => {}
        }
    }

    /// Processes `INSTALLMESSAGE_ACTIONDATA` when per-action-data progress is enabled.
    pub fn on_action_data(&mut self) {
        if self.action_data_enabled && self.action_data_step > 0 {
            self.advance(self.action_data_step);
        }
    }

    /// Processes `INSTALLMESSAGE_ACTIONSTART` (resets per-action-data step unless re-enabled).
    pub fn on_action_start(&mut self) {
        self.action_data_enabled = false;
        self.action_data_step = 0;
    }

    fn advance(&mut self, delta: u64) {
        if delta == 0 || self.total == 0 {
            return;
        }
        if self.forward {
            self.completed = self.completed.saturating_add(delta).min(self.total);
        } else {
            self.completed = self.completed.saturating_sub(delta);
        }
    }

    /// Returns `Some(0..=100)` when determinate, or `None` for marquee/indeterminate mode.
    pub fn percent(&self) -> Option<u8> {
        if !self.determinate || self.total == 0 {
            return None;
        }
        // Use u128 to guarantee zero overflow even if total is near u64::MAX.
        let pct = (u128::from(self.completed).saturating_mul(100)) / u128::from(self.total);
        Some(pct.min(100) as u8)
    }

    pub fn is_rollback(&self) -> bool {
        self.determinate && !self.forward
    }
}

fn positive_ticks(v: i32) -> u64 {
    if v == MSI_NULL_INTEGER || v <= 0 {
        0
    } else {
        v as u64
    }
}

/// Filters `INSTALLMESSAGE_FILESINUSE` pairs `(proc_id_or_name, display_title)` to remove the
/// current process itself (WIN-W11 S6).
///
/// Windows Installer populates `INSTALLMESSAGE_FILESINUSE` with `(field 2k+1, field 2k+2)` pairs
/// (odd field = PID or executable name, even field = window title or process description).
/// Because `shanjie-maintain.exe` lives inside `InstallDir` and has a visible window, we filter
/// out any entry matching `self_pid`, `self_exe_name` (case-insensitive, stripping any path),
/// or `self_window_title`. Remaining entries have any path prefixes stripped to avoid leaking
/// file system paths into the UI.
pub fn filter_files_in_use(
    pairs: &[(String, String)],
    self_pid: u32,
    self_exe_name: &str,
    self_window_title: &str,
) -> Vec<String> {
    let self_pid_str = self_pid.to_string();
    let self_exe_lower = basename(self_exe_name).to_ascii_lowercase();
    let mut out = Vec::new();
    for (first, second) in pairs {
        let f1 = first.trim();
        let f2 = second.trim();
        if f1.is_empty() && f2.is_empty() {
            continue;
        }
        let f1_base = basename(f1).to_ascii_lowercase();
        let f2_base = basename(f2).to_ascii_lowercase();
        if f1 == self_pid_str
            || f2 == self_pid_str
            || (!self_exe_lower.is_empty() && (f1_base == self_exe_lower || f2_base == self_exe_lower))
            || (!self_window_title.is_empty() && (f1 == self_window_title || f2 == self_window_title))
        {
            continue;
        }
        // Prefer the user-facing window title (`f2`), falling back to sanitized basename of `f1`.
        let label = if !f2.is_empty() {
            sanitize_display_name(f2)
        } else {
            sanitize_display_name(f1)
        };
        if !label.is_empty() && !out.contains(&label) {
            out.push(label);
        }
    }
    out
}

fn basename(s: &str) -> &str {
    s.rsplit(['\\', '/']).next().unwrap_or(s)
}

fn sanitize_display_name(s: &str) -> String {
    let base = if s.contains('\\') || s.contains('/') { basename(s) } else { s };
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(80).collect();
    cleaned.trim().to_owned()
}

/// R2-safe error display strings: ONLY fixed Chinese text and numeric Win32/MSI error codes (S6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDisplay {
    pub heading: &'static str,
    pub summary: &'static str,
    pub detail_code_only: String,
}

/// Win32 / Windows Installer error codes with dedicated user-facing Chinese guidance.
pub const ERROR_SUCCESS_CODE: u32 = 0;
pub const ERROR_CANCELLED_CODE: u32 = 1223;
pub const ERROR_INSTALL_USEREXIT_CODE: u32 = 1602;
pub const ERROR_INSTALL_FAILURE_CODE: u32 = 1603;
pub const ERROR_UNKNOWN_PRODUCT_CODE: u32 = 1605;
pub const ERROR_INSTALL_SOURCE_ABSENT_CODE: u32 = 1612;
pub const ERROR_INSTALL_ALREADY_RUNNING_CODE: u32 = 1618;
pub const ERROR_PRODUCT_VERSION_CODE: u32 = 1638;
pub const ERROR_SUCCESS_REBOOT_REQUIRED_CODE: u32 = 3010;

/// Internal error codes for setup-side failures (distinct from Win32/MSI codes).
pub const ERR_EXTRACT_RESOURCE_MISSING: u32 = 0xE001;
pub const ERR_EXTRACT_TEMP_FAILED: u32 = 0xE002;
pub const ERR_EXTRACT_HASH_MISMATCH: u32 = 0xE003;
pub const ERR_MSI_DLL_UNAVAILABLE: u32 = 0xE004;
pub const ERR_PRODUCT_CODE_INVALID: u32 = 0xE005;

/// Returns `true` for MSI return codes representing a successful completion (`0` or `3010`).
pub const fn is_msi_success(code: u32) -> bool {
    code == ERROR_SUCCESS_CODE || code == ERROR_SUCCESS_REBOOT_REQUIRED_CODE
}

/// Formats an R2-safe error display strictly from `op` and numeric `code` (zero paths, zero usernames, zero MSI dumps).
pub fn format_error(op: OperationKind, code: u32) -> ErrorDisplay {
    let summary = match code {
        ERROR_CANCELLED_CODE => "已取消使用者帳戶控制（UAC）授權，沒有變更任何檔案。",
        ERROR_INSTALL_USEREXIT_CODE => "操作已取消，系統已自動還原先前的狀態。",
        ERROR_UNKNOWN_PRODUCT_CODE => "這台電腦目前沒有安裝善解輸入法。",
        ERROR_INSTALL_SOURCE_ABSENT_CODE => "找不到安裝來源檔，請重新執行善解輸入法安裝程式進行修復。",
        ERROR_INSTALL_ALREADY_RUNNING_CODE => "目前已有另一個安裝程式正在執行，請稍候完成後再試一次。",
        ERROR_PRODUCT_VERSION_CODE => "這台電腦已經安裝了相同或較新版本的善解輸入法。",
        ERROR_INSTALL_FAILURE_CODE => "安裝過程發生錯誤，系統已自動還原先前的狀態。",
        ERR_EXTRACT_RESOURCE_MISSING => "安裝程式內部封裝資料遺失或損毀，請重新下載安裝程式。",
        ERR_EXTRACT_TEMP_FAILED => "無法建立受保護的暫存安裝目錄，請確認磁碟空間與權限。",
        ERR_EXTRACT_HASH_MISMATCH => "內嵌安裝封裝完整性驗證失敗，已中止安裝。請重新下載安裝程式。",
        ERR_MSI_DLL_UNAVAILABLE => "無法載入系統 Windows Installer 元件（msi.dll）。",
        ERR_PRODUCT_CODE_INVALID => "無法驗證已安裝之產品識別碼。",
        _ => "執行過程發生未預期的錯誤，系統未完成本次操作。",
    };
    let detail_code_only = format!(
        "操作：{}\r\n錯誤代碼：{} (0x{:08X})\r\n說明：{}",
        op.label(),
        code,
        code,
        summary
    );
    ErrorDisplay {
        heading: op.error_heading(),
        summary,
        detail_code_only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_handles_msi_null_integer_zero_total_negative_and_overflow() {
        let mut p = ProgressState::new();
        assert_eq!(p.percent(), None);

        // MSI_NULL_INTEGER everywhere must not panic.
        p.on_progress_record(MSI_NULL_INTEGER, MSI_NULL_INTEGER, MSI_NULL_INTEGER, MSI_NULL_INTEGER);
        p.on_progress_record(0, MSI_NULL_INTEGER, MSI_NULL_INTEGER, MSI_NULL_INTEGER);
        assert_eq!(p.percent(), None);
        p.on_progress_record(2, MSI_NULL_INTEGER, 0, 0);
        p.on_progress_record(3, MSI_NULL_INTEGER, 0, 0);
        assert_eq!(p.percent(), None);

        // Zero total and negative ticks must not divide by zero or panic.
        p.on_progress_record(0, 0, 0, 0);
        p.on_progress_record(2, -50, 0, 0);
        p.on_progress_record(2, 100, 0, 0);
        assert_eq!(p.percent(), None);

        // Normal forward progress + overflow saturation.
        p.on_progress_record(0, 1000, 0, 0);
        assert_eq!(p.percent(), Some(0));
        assert!(!p.is_rollback());
        p.on_progress_record(2, 250, 0, 0);
        assert_eq!(p.percent(), Some(25));
        p.on_progress_record(1, 50, 1, 0);
        p.on_action_data();
        assert_eq!(p.percent(), Some(30));
        p.on_action_start();
        p.on_action_data();
        assert_eq!(p.percent(), Some(30));
        p.on_progress_record(2, i32::MAX, 0, 0);
        assert_eq!(p.percent(), Some(100));

        // Extend total beyond i32::MAX safely.
        p.on_progress_record(3, i32::MAX, 0, 0);
        assert!(p.percent().unwrap() <= 100);

        // Rollback direction (f3 == 1).
        p.on_progress_record(0, 100, 1, 0);
        assert!(p.is_rollback());
        assert_eq!(p.percent(), Some(100));
        p.on_progress_record(2, 40, 0, 0);
        assert_eq!(p.percent(), Some(60));
        p.on_progress_record(2, 999, 0, 0);
        assert_eq!(p.percent(), Some(0));
    }

    #[test]
    fn files_in_use_filters_self_and_sanitizes_other_apps() {
        // Self-only entries yield empty list -> silent IDIGNORE.
        let only_self = vec![
            ("4321".to_owned(), "管理善解輸入法".to_owned()),
            (r"C:\Apps\Shanjie\SHANJIE-MAINTAIN.EXE".to_owned(), "善解".to_owned()),
            ("9999".to_owned(), "管理善解輸入法".to_owned()),
        ];
        assert!(filter_files_in_use(&only_self, 4321, "shanjie-maintain.exe", "管理善解輸入法").is_empty());

        // Mixed self + Notepad yields only Notepad, with paths stripped.
        let mixed = vec![
            ("4321".to_owned(), "管理善解輸入法".to_owned()),
            ("8888".to_owned(), "未命名 - 記事本".to_owned()),
            (r"C:\Apps\Demo\editor.exe".to_owned(), "".to_owned()),
        ];
        let got = filter_files_in_use(&mixed, 4321, "shanjie-maintain.exe", "管理善解輸入法");
        assert_eq!(got, vec!["未命名 - 記事本".to_owned(), "editor.exe".to_owned()]);
    }

    #[test]
    fn error_formatting_is_r2_safe_and_handles_1612() {
        let e1612 = format_error(OperationKind::Repair, ERROR_INSTALL_SOURCE_ABSENT_CODE);
        assert_eq!(e1612.heading, "操作未完成");
        assert!(e1612.summary.contains("找不到安裝來源檔"));
        assert!(e1612.detail_code_only.contains("1612"));
        assert!(e1612.detail_code_only.contains("0x0000064C"));
        assert!(!e1612.detail_code_only.contains('\\'));
        assert!(!e1612.detail_code_only.contains(":/"));

        for code in [
            ERROR_CANCELLED_CODE,
            ERROR_INSTALL_USEREXIT_CODE,
            ERROR_INSTALL_FAILURE_CODE,
            ERROR_UNKNOWN_PRODUCT_CODE,
            ERROR_INSTALL_ALREADY_RUNNING_CODE,
            ERROR_PRODUCT_VERSION_CODE,
            ERR_EXTRACT_HASH_MISMATCH,
            99999,
        ] {
            let e = format_error(OperationKind::Install, code);
            assert!(e.detail_code_only.contains(&code.to_string()));
            assert!(!e.detail_code_only.contains('\\'), "must not contain Windows paths");
            assert!(!e.detail_code_only.contains('/'), "must not contain POSIX paths");
        }
    }
}
