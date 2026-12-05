//! The custom actions of the Windows installer (windows/installer/shanjie.wxs), exported from `installer-ca.dll`:
//!
//! - `AskKeep` (immediate, basic or reduced UI uninstall): pure-Rust `DLGTEMPLATE` + `DialogBoxIndirectParamW`
//!   with two default-checked boxes ("保留設定", "保留選字記憶"); writes `KEEPSETTINGS` and `KEEPMEMORY`,
//!   or ends the uninstall when the user cancels. Fail-closed keeps both on any error/panic.
//! - `KillHost` (deferred, system): ends every process whose image path is the installed `shanjie-host.exe` (its CustomActionData).
//! - `DeleteSettings` (deferred, impersonated): deletes the uninstalling user's `HKCU\Software\Shanjie` without following registry links.
//! - `DeleteMemory` (deferred, impersonated): resolves `HKLM\...\ProfileList\<user_sid>\ProfileImagePath` (expanding ONLY leading
//!   `%SystemDrive%`), walks `\??\<profile_root>\AppData\Local\Shanjie\learning` layer-by-layer with `NtOpenFile`
//!   (`FILE_OPEN_REPARSE_POINT`), verifies `!REPARSE_POINT` and strict `Owner == user_sid`, and handle-relative deletes only the
//!   4 whitelisted learning/lock files plus empty `learning` & `Shanjie` directories.
//!
//! Only the Windows code is Windows-only (`ca`); the rules it applies (`DLGTEMPLATE` construction, dialog answer,
//! `ProfileImagePath` expansion, path comparison, settings/memory layers) are plain functions here, built and tested on every platform.
use shanjie_win_proto::ids::RELEASE;

#[cfg(windows)]
mod ca;
// The token facts of the text service, shared by path like the host does (one copy).
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../tip/src/token.rs"]
mod token;

/// The id of the dialog's "uninstall" button (clear of IDOK..IDCONTINUE).
pub const UNINSTALL_BUTTON: i32 = 100;
/// IDCANCEL: the "cancel" button, Esc and the close box.
pub const CANCEL_BUTTON: i32 = 2;
/// Checkbox control IDs in `AskKeep`'s `DLGTEMPLATE`.
pub const ID_KEEP_SETTINGS: u16 = 201;
pub const ID_KEEP_MEMORY: u16 = 202;

/// What `AskKeep` does with the dialog's result.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// The user cancelled: the uninstall ends (ERROR_INSTALL_USEREXIT).
    Cancel,
    /// Go on and set `KEEPSETTINGS` and `KEEPMEMORY` to 1 (true) or 0 (false).
    Keep { settings: bool, memory: bool },
    /// The dialog failed or answered something unknown: fail-closed keeps both (`KEEPSETTINGS=1`, `KEEPMEMORY=1`)
    /// after the normalising `SetKEEPSETTINGS` / `SetKEEPMEMORY` and the uninstall goes on.
    AsIfNoDialog,
}

/// `shown`: `DialogBoxIndirectParamW` succeeded; `button`, `keep_settings` and `keep_memory` are what it returned.
pub fn answer(shown: bool, button: i32, keep_settings: bool, keep_memory: bool) -> Answer {
    match (shown, button) {
        (false, _) => Answer::AsIfNoDialog,
        (true, UNINSTALL_BUTTON) => Answer::Keep { settings: keep_settings, memory: keep_memory },
        (true, CANCEL_BUTTON) => Answer::Cancel,
        _ => Answer::AsIfNoDialog,
    }
}

// ---- Pure-Rust Win32 `DLGTEMPLATE` builder for `AskKeep` (WIN-W4 §1.5, F10) ----

// Standard Win32 dialog/control style constants (portable across platforms for unit testing).
const DS_SETFONT: u32 = 0x0040;
const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const SS_LEFT: u32 = 0x0000;

/// Predefined Win32 dialog control class ordinals (`0xFFFF`, ordinal).
pub const ATOM_BUTTON: u16 = 0x0080;
pub const ATOM_STATIC: u16 = 0x0082;

struct TemplateBuilder {
    words: Vec<u16>,
}

impl TemplateBuilder {
    fn new() -> Self {
        Self { words: Vec::with_capacity(256) }
    }
    fn push_u16(&mut self, v: u16) {
        self.words.push(v);
    }
    fn push_i16(&mut self, v: i16) {
        self.words.push(v as u16);
    }
    fn push_u32(&mut self, v: u32) {
        self.words.push((v & 0xFFFF) as u16);
        self.words.push((v >> 16) as u16);
    }
    fn push_wstr(&mut self, s: &str) {
        self.words.extend(s.encode_utf16());
        self.words.push(0);
    }
    fn align_dword(&mut self) {
        if self.words.len() % 2 != 0 {
            self.words.push(0);
        }
    }
    fn push_item(&mut self, style: u32, x: i16, y: i16, cx: i16, cy: i16, id: u16, class_atom: u16, text: &str) {
        self.align_dword();
        // DLGITEMTEMPLATE (18 bytes = 9 u16s)
        self.push_u32(style);
        self.push_u32(0); // dwExtendedStyle
        self.push_i16(x);
        self.push_i16(y);
        self.push_i16(cx);
        self.push_i16(cy);
        self.push_u16(id);
        // Predefined class ordinal: 0xFFFF followed by atom
        self.push_u16(0xFFFF);
        self.push_u16(class_atom);
        // Title (NUL-terminated UTF-16)
        self.push_wstr(text);
        // Creation data length (0 bytes)
        self.push_u16(0);
    }
    /// Packs the UTF-16 stream into a 4-byte aligned `Vec<u32>` suitable for `*const DLGTEMPLATE`.
    fn finish(mut self) -> Vec<u32> {
        self.align_dword();
        self.words
            .chunks_exact(2)
            .map(|c| u32::from(c[0]) | (u32::from(c[1]) << 16))
            .collect()
    }
}

/// Builds the 4-byte aligned in-memory Win32 `DLGTEMPLATE` for `AskKeep` (WIN-W4 §1.5, F10):
/// 2 static labels, 2 `BS_AUTOCHECKBOX` controls ("保留設定", "保留選字記憶"), and 2 push buttons
/// ("解除安裝", "取消"). Zero edit boxes, zero links, zero external content.
pub fn build_ask_keep_template() -> Vec<u32> {
    let mut b = TemplateBuilder::new();
    // DLGTEMPLATE header (18 bytes = 9 u16s)
    b.push_u32(WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | DS_MODALFRAME | DS_CENTER | DS_SETFONT);
    b.push_u32(0); // dwExtendedStyle
    b.push_u16(6); // cdit = 6 controls
    b.push_i16(0); // x
    b.push_i16(0); // y
    b.push_i16(260); // cx
    b.push_i16(128); // cy
    b.push_u16(0); // menu (none)
    b.push_u16(0); // window class (default dialog class)
    b.push_wstr("善解輸入法"); // title
    // DS_SETFONT fields: pointsize + typeface
    b.push_u16(9);
    b.push_wstr("Microsoft JhengHei UI");

    // 1-2: Static instructions (no links, no edit controls)
    b.push_item(WS_CHILD | WS_VISIBLE | SS_LEFT, 12, 10, 236, 14, 0xFFFF, ATOM_STATIC, "要解除安裝善解輸入法嗎？");
    b.push_item(
        WS_CHILD | WS_VISIBLE | SS_LEFT,
        12,
        26,
        236,
        24,
        0xFFFF,
        ATOM_STATIC,
        "開著的 App 如果還在用善解輸入法，要等那些 App 重新開啟之後，善解輸入法才會完全移除。",
    );
    // 3-4: Two checkboxes (checked by default in WM_INITDIALOG)
    b.push_item(WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX, 12, 56, 236, 12, ID_KEEP_SETTINGS, ATOM_BUTTON, "保留設定");
    b.push_item(WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX, 12, 72, 236, 12, ID_KEEP_MEMORY, ATOM_BUTTON, "保留選字記憶");
    // 5-6: Uninstall (default) and Cancel buttons
    b.push_item(
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
        128,
        100,
        58,
        16,
        UNINSTALL_BUTTON as u16,
        ATOM_BUTTON,
        "解除安裝",
    );
    b.push_item(
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON,
        192,
        100,
        56,
        16,
        CANCEL_BUTTON as u16,
        ATOM_BUTTON,
        "取消",
    );

    b.finish()
}

fn fold(c: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&c) {
        c - 32
    } else {
        c
    }
}

/// Two Win32 paths name the same file for `KillHost`: equal ignoring ASCII case.
// ponytail: ASCII-only folding. It never equates two paths NTFS tells apart (NTFS folds at least ASCII), so a mismatch can only spare a
// process, never end a wrong one; the installed path is ASCII unless Program Files is on a non-ASCII path, where an equal-case path still matches.
pub fn same_path(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| fold(*x) == fold(*y))
}

/// The process id in Windows Installer's CLIENTPROCESSID property: decimal ASCII digits only, at most 10, not 0, fits a u32. Anything else
/// is no id (the AskKeep dialog then attaches to no thread).
pub fn parse_pid(v: &[u16]) -> Option<u32> {
    if v.is_empty() || v.len() > 10 || !v.iter().all(|c| (u16::from(b'0')..=u16::from(b'9')).contains(c)) {
        return None;
    }
    let n = v.iter().fold(0u64, |n, c| n * 10 + u64::from(c - u16::from(b'0')));
    u32::try_from(n).ok().filter(|&n| n != 0)
}

/// `KillHost`'s parameter is acceptable: a drive-absolute path (`X:\…`) whose last component is `shanjie-host.exe`, with no NUL. Anything
/// else (an empty CustomActionData, a relative path, another program) ends nothing.
pub fn is_host_path(p: &[u16]) -> bool {
    let name: Vec<u16> = r"\shanjie-host.exe".encode_utf16().collect();
    p.len() > 2 + name.len()
        && u8::try_from(p[0]).is_ok_and(|c| c.is_ascii_alphabetic())
        && p[1] == u16::from(b':')
        && p[2] == u16::from(b'\\')
        && !p.contains(&0)
        && same_path(&p[p.len() - name.len()..], &name)
}

/// Expands `HKLM\...\ProfileList\<sid>\ProfileImagePath` into an NT object path `\??\<drive>:\<rest>` (WIN-W4 §1.5, F1):
/// - Expands ONLY a leading `%SystemDrive%` (ASCII case-insensitive) using the first two UTF-16 units (`X:`) of `sys_win_dir`
///   (obtained from `kernel32::GetSystemWindowsDirectoryW`).
/// - Rejects any other `%`, any NUL, any `/`, any non-drive-absolute path, bare drive root (`X:\`), empty segments (`\\`), `.`, or `..`.
/// - Returns `\??\<expanded>` without trailing `\` or trailing NUL (ready for `UNICODE_STRING`).
pub fn expand_profile_image_path(raw: &[u16], sys_win_dir: &[u16]) -> Option<Vec<u16>> {
    // Strip trailing NULs (RegGetValueW returns NUL-terminated UTF-16).
    let mut s = raw;
    while s.last() == Some(&0) {
        s = &s[..s.len() - 1];
    }
    if s.is_empty() || s.contains(&0) {
        return None;
    }
    // Validate `sys_win_dir` starts with `<ASCII letter>:`.
    if sys_win_dir.len() < 2 || !u8::try_from(sys_win_dir[0]).is_ok_and(|c| c.is_ascii_alphabetic()) || sys_win_dir[1] != u16::from(b':') {
        return None;
    }
    let sys_drive = &sys_win_dir[..2];
    const PREFIX_LEN: usize = 13; // "%SystemDrive%"
    let prefix: [u16; PREFIX_LEN] = [
        b'%' as u16, b'S' as u16, b'y' as u16, b's' as u16, b't' as u16, b'e' as u16, b'm' as u16, b'D' as u16, b'r' as u16, b'i' as u16, b'v' as u16, b'e' as u16, b'%' as u16,
    ];

    let mut expanded: Vec<u16> = if s.len() >= PREFIX_LEN && same_path(&s[..PREFIX_LEN], &prefix) {
        let mut v = Vec::with_capacity(2 + s.len() - PREFIX_LEN);
        v.extend_from_slice(sys_drive);
        v.extend_from_slice(&s[PREFIX_LEN..]);
        v
    } else {
        s.to_vec()
    };

    // Strip a single optional trailing backslash (e.g. `C:\Profiles\Demo\`), never more.
    if expanded.len() > 3 && expanded.last() == Some(&u16::from(b'\\')) {
        expanded.pop();
    }

    // Must not contain any remaining `%`, `/`, or NUL.
    if expanded.iter().any(|&c| c == 0 || c == u16::from(b'%') || c == u16::from(b'/')) {
        return None;
    }
    // Must be a drive-absolute path with at least one component (`X:\<non-empty>`).
    if expanded.len() < 4
        || !u8::try_from(expanded[0]).is_ok_and(|c| c.is_ascii_alphabetic())
        || expanded[1] != u16::from(b':')
        || expanded[2] != u16::from(b'\\')
    {
        return None;
    }
    // Validate every path component after `X:\`: no empty (`\\`), no `.`, no `..`.
    let dot = u16::from(b'.');
    for seg in expanded[3..].split(|&c| c == u16::from(b'\\')) {
        if seg.is_empty() || seg == [dot] || seg == [dot, dot] {
            return None;
        }
    }

    let mut nt = Vec::with_capacity(4 + expanded.len());
    nt.extend_from_slice(&[b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16]);
    nt.extend_from_slice(&expanded);
    Some(nt)
}

/// The settings key `DeleteSettings` removes, as the layers it opens one by one under the user's hive: the RELEASE identity's
/// `Software\Shanjie` (the installer only installs that identity). `None` if the table held an empty layer.
pub fn settings_layers() -> Option<Vec<&'static str>> {
    let v: Vec<&'static str> = RELEASE.settings_key.split('\\').collect();
    (v.len() >= 2 && v.iter().all(|s| !s.is_empty())).then_some(v)
}

/// The `%LOCALAPPDATA%` subfolder `DeleteMemory` cleans: the RELEASE identity's `Shanjie`.
pub fn memory_timing_dir() -> &'static str {
    RELEASE.timing_dir
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn the_client_process_id() {
        assert_eq!(parse_pid(&w("3900")), Some(3900));
        assert_eq!(parse_pid(&w("4294967295")), Some(u32::MAX));
        for bad in ["", "0", "4294967296", "12345678901", "-1", " 12", "12 ", "1a", "１２"] {
            assert_eq!(parse_pid(&w(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn the_dialog_answer() {
        // All 4 combinations of (keep_settings, keep_memory).
        assert_eq!(answer(true, UNINSTALL_BUTTON, true, true), Answer::Keep { settings: true, memory: true });
        assert_eq!(answer(true, UNINSTALL_BUTTON, true, false), Answer::Keep { settings: true, memory: false });
        assert_eq!(answer(true, UNINSTALL_BUTTON, false, true), Answer::Keep { settings: false, memory: true });
        assert_eq!(answer(true, UNINSTALL_BUTTON, false, false), Answer::Keep { settings: false, memory: false });
        // Cancel ignores checkboxes.
        assert_eq!(answer(true, CANCEL_BUTTON, false, false), Answer::Cancel);
        assert_eq!(answer(true, CANCEL_BUTTON, true, true), Answer::Cancel);
        // A failed dialog or unknown button keeps both (fail-closed) and goes on.
        assert_eq!(answer(false, UNINSTALL_BUTTON, false, false), Answer::AsIfNoDialog);
        assert_eq!(answer(false, CANCEL_BUTTON, false, false), Answer::AsIfNoDialog);
        assert_eq!(answer(true, 0, false, false), Answer::AsIfNoDialog, "no button");
        assert_eq!(answer(true, 1, false, false), Answer::AsIfNoDialog, "IDOK is not one of ours");
    }

    #[test]
    fn ask_keep_dlgtemplate_alignment_and_controls() {
        let buf = build_ask_keep_template();
        assert!(!buf.is_empty());
        // Unpack `Vec<u32>` back into `Vec<u16>` so we can verify every field and DWORD boundary.
        let words: Vec<u16> = buf.iter().flat_map(|&d| [(d & 0xFFFF) as u16, (d >> 16) as u16]).collect();
        let read_u32 = |i: usize| u32::from(words[i]) | (u32::from(words[i + 1]) << 16);
        let read_wstr = |mut i: usize| -> (String, usize) {
            let start = i;
            while words[i] != 0 {
                i += 1;
            }
            (String::from_utf16(&words[start..i]).expect("valid UTF-16"), i + 1)
        };

        let style = read_u32(0);
        let ex_style = read_u32(2);
        let cdit = words[4];
        assert_eq!(style, WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | DS_MODALFRAME | DS_CENTER | DS_SETFONT);
        assert_eq!(ex_style, 0);
        assert_eq!(cdit, 6, "2 static labels + 2 checkboxes + 2 buttons");
        // Skip x, y, cx, cy (words 5..9), menu (9), class (10).
        assert_eq!(words[9], 0, "no menu");
        assert_eq!(words[10], 0, "default dialog class");
        let (title, mut pos) = read_wstr(11);
        assert_eq!(title, "善解輸入法");
        let pt = words[pos];
        assert_eq!(pt, 9);
        let (font, next_pos) = read_wstr(pos + 1);
        assert_eq!(font, "Microsoft JhengHei UI");
        pos = next_pos;

        let mut parsed = Vec::new();
        for idx in 0..cdit {
            if pos % 2 != 0 {
                assert_eq!(words[pos], 0, "padding word before item {idx} must be 0");
                pos += 1;
            }
            assert_eq!(pos % 2, 0, "item {idx} MUST start on a DWORD (4-byte) boundary");
            let item_style = read_u32(pos);
            let item_ex = read_u32(pos + 2);
            assert_eq!(item_ex, 0);
            let id = words[pos + 8];
            assert_eq!(words[pos + 9], 0xFFFF, "item {idx} uses predefined class atom");
            let class_atom = words[pos + 10];
            assert!(class_atom == ATOM_BUTTON || class_atom == ATOM_STATIC, "item {idx} must only be Button or Static (no Edit/SysLink)");
            let (text, after_text) = read_wstr(pos + 11);
            assert_eq!(words[after_text], 0, "item {idx} has zero creation data");
            pos = after_text + 1;
            parsed.push((id, class_atom, item_style, text));
        }

        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0].1, ATOM_STATIC);
        assert_eq!(parsed[1].1, ATOM_STATIC);
        assert_eq!((parsed[2].0, parsed[2].1, parsed[2].3.as_str()), (ID_KEEP_SETTINGS, ATOM_BUTTON, "保留設定"));
        assert_eq!(parsed[2].2 & 0xF, BS_AUTOCHECKBOX);
        assert_eq!((parsed[3].0, parsed[3].1, parsed[3].3.as_str()), (ID_KEEP_MEMORY, ATOM_BUTTON, "保留選字記憶"));
        assert_eq!(parsed[3].2 & 0xF, BS_AUTOCHECKBOX);
        assert_eq!((parsed[4].0, parsed[4].1, parsed[4].3.as_str()), (UNINSTALL_BUTTON as u16, ATOM_BUTTON, "解除安裝"));
        assert_eq!(parsed[4].2 & 0xF, BS_DEFPUSHBUTTON);
        assert_eq!((parsed[5].0, parsed[5].1, parsed[5].3.as_str()), (CANCEL_BUTTON as u16, ATOM_BUTTON, "取消"));
        assert_eq!(parsed[5].2 & 0xF, BS_PUSHBUTTON);
    }

    #[test]
    fn profile_image_path_expansion_and_rejection() {
        let sys = w(r"C:\Windows");
        assert_eq!(expand_profile_image_path(&w(r"%SystemDrive%\Profiles\Demo"), &sys), Some(w(r"\??\C:\Profiles\Demo")));
        assert_eq!(expand_profile_image_path(&w(r"%SYSTEMDRIVE%\Profiles\Demo\"), &sys), Some(w(r"\??\C:\Profiles\Demo")));
        let mut with_nul = w(r"%SystemDrive%\Profiles\Demo");
        with_nul.push(0);
        assert_eq!(expand_profile_image_path(&with_nul, &sys), Some(w(r"\??\C:\Profiles\Demo")));
        assert_eq!(expand_profile_image_path(&w(r"D:\Profiles\Bob"), &sys), Some(w(r"\??\D:\Profiles\Bob")));
        assert_eq!(expand_profile_image_path(&w(r"%SystemDrive%\Profiles\小明"), &w(r"E:\WINDOWS")), Some(w(r"\??\E:\Profiles\小明")));

        // Reject any other env var, traversal, UNC, bare root, forward slash, double backslash, interior NUL, bad sys_win_dir.
        for bad in [
            "",
            r"%USERPROFILE%\Demo",
            r"%SystemDrive%\Profiles\%USERNAME%",
            r"C:\Profiles\..\Windows",
            r"C:\Profiles\.\Demo",
            r"C:\",
            r"C:",
            r"C:Profiles\Demo",
            r"\\server\share\Demo",
            r"C:/Profiles/Demo",
            r"C:\Profiles\\Demo",
            "C:\\Profiles\\De\0mo",
        ] {
            assert_eq!(expand_profile_image_path(&w(bad), &sys), None, "must reject {bad:?}");
        }
        assert_eq!(expand_profile_image_path(&w(r"%SystemDrive%\Profiles\Demo"), &w(r"\Windows")), None, "invalid sys_win_dir rejected");
    }

    #[test]
    fn paths_compare_ignoring_ascii_case_only() {
        let p = w(r"C:\Program Files\Shanjie\shanjie-host.exe");
        assert!(same_path(&p, &w(r"c:\PROGRAM FILES\shanjie\SHANJIE-HOST.EXE")));
        assert!(!same_path(&p, &w(r"C:\Program Files\shanjie-dev\shanjie-host.exe")), "the development build's host");
        assert!(!same_path(&p, &w(r"C:\Program Files\Shanjie\shanjie-host.exe ")), "a longer path");
        assert!(!same_path(&p, &w(r"C:\Program Files\Shanjie\shanjie-host.ex")), "a shorter path");
        assert!(!same_path(&p, &w(r"D:\Program Files\Shanjie\shanjie-host.exe")), "another drive");
        assert!(!same_path(&w("É"), &w("é")), "non-ASCII letters are compared exactly");
        assert!(!same_path(&w("@"), &w("`")), "only letters fold");
        assert!(same_path(&[], &[]));
    }

    #[test]
    fn only_a_drive_absolute_host_path_is_a_parameter() {
        assert!(is_host_path(&w(r"C:\Program Files\Shanjie\shanjie-host.exe")));
        assert!(is_host_path(&w(r"d:\x\SHANJIE-HOST.EXE")));
        assert!(!is_host_path(&w("")), "empty CustomActionData");
        assert!(!is_host_path(&w("shanjie-host.exe")), "a bare name");
        assert!(!is_host_path(&w(r"C:shanjie-host.exe")), "drive-relative");
        assert!(!is_host_path(&w(r"\\server\share\shanjie-host.exe")), "UNC");
        assert!(!is_host_path(&w(r"C:\Program Files\Shanjie\notepad.exe")), "another program");
        assert!(!is_host_path(&w(r"C:\Program Files\Shanjie\xshanjie-host.exe")), "a name that only ends the same");
        assert!(!is_host_path(&w(r"C:\shanjie-host.exe.bak")));
        assert!(!is_host_path(&w("C:\\a\0\\shanjie-host.exe")), "a NUL inside");
        assert!(!is_host_path(&w(r"C:\shanjie-host.exe")), "the drive root: never where the installer puts it");
    }

    #[test]
    fn the_settings_key_and_memory_dir_are_the_release_identitys() {
        assert_eq!(settings_layers(), Some(vec!["Software", "Shanjie"]));
        assert_eq!(RELEASE.settings_key, r"Software\Shanjie");
        assert_eq!(memory_timing_dir(), "Shanjie");
    }
}
