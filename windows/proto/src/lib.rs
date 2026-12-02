//! The wire format between the shanjie TSF client (the DLL), the settings app, and the resident host (docs/spec/windows-tip.md §5.3).
//!
//! Fixed width, little endian, no self-describing serialisation. Every message is `u32 len` (the whole message, these four bytes
//! included), `u16 proto`, `u16 type`, `u64 seq`, then the body of its type. A string is a `u32` count of UTF-16 units and the units;
//! a boolean is one byte, 0 or 1.
//!
//! The parsing rules of both ends live here: the length is checked before anything is allocated (`frame_len`), types are
//! white-listed per direction, a string may not run past the body or exceed its per-field UTF-16 cap (`text_bounded`), a body may
//! not have bytes left over, and a host connection starts with exactly one `Hello` (`HostSession`). Every failure is `None` or
//! `Accept::Drop`: the caller drops the connection without an answer. `out_ok` holds the client's extra checks of an `Out`,
//! `snapshot_ok` those of the `Out` a `Polled` carries.
//!
//! R2: the messages carry typed text, app identifiers and diagnostic snapshots, so nothing here derives `Debug`
//! (no sensitive text reaches a log through `{:?}`).

pub mod ids;
pub mod settings;
pub mod winres;

/// Embedded build version from `SHANJIE_VERSION` (WIN-W9 §1.3).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AppVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub text: &'static str,
}

impl AppVersion {
    pub const fn tuple(self) -> (u16, u16, u16) {
        (self.major, self.minor, self.patch)
    }
}

include!(concat!(env!("OUT_DIR"), "/version.rs"));

/// 2: `Out` carries `candidate_first` and `candidate_total` and `candidates` is filled.
/// 3: `Welcome` carries `key_scheme`.
/// 4: semantic rerank (`Out.pending`, `Poll` / `Polled`, `T_PUSHED` malformed).
/// 5 (WIN-W1..W9): fixed-width `ClientConfig` in `Welcome` and `T_CONFIG`, `T_GET_CONFIG`, `T_PICK`, `T_SET_ASCII`,
/// `T_GET_DIAG` / `T_DIAG`, `T_CLEAR_LEARNING` / `T_CLEARED`, `T_PAGE`, `Hello.app_id`, `Key.allow_learning` / `left_context`,
/// `CAND_MAX = 45`, and extended `Out` / `Polled` fields.
/// 6 (WIN-W12): extends `ClientConfig` with 5 fixed-width, zero-string fields (`demote_sensitive`, `rerank`, `loaded_packs_mask`,
/// `app_chat_state`, `update_avail`) and adds `T_MENU_ACTION (0x0C / 12)` (`ClientMsg::MenuAction { action: u8 }`, closed enum `0..=10`),
/// while preserving `T_PAGE (0x0B / 11)`. A PROTO 5 host answers a PROTO 6 `Hello` with `Refuse { 1 }`, and vice versa.
pub const PROTO: u16 = 6;
/// The most candidates one `Out` may carry (expanded grid up to 5 x 9 = 45; fits well inside `MAX_LEN`).
pub const CAND_MAX: usize = 45;
/// The longest candidate text of an `Out`, in UTF-16 units.
pub const CAND_MAX_UTF16: usize = 64;
/// Maximum UTF-16 code units in `Key.left_context` (checked before allocation).
pub const LEFT_MAX_UTF16: usize = 256;
/// Maximum UTF-16 code units in `Hello.app_id` (checked before allocation).
pub const APP_ID_MAX_UTF16: usize = 256;
/// Maximum UTF-16 code units in `Diag.text` (checked before allocation).
pub const DIAG_MAX_UTF16: usize = 16384;
pub const HEADER_LEN: usize = 16;
pub const MAX_LEN: usize = 64 * 1024;

// Client to host.
pub const T_HELLO: u16 = 1;
pub const T_KEY: u16 = 2;
pub const T_RELEASE: u16 = 3;
pub const T_RESET: u16 = 4;
/// "Is the rerank of my composition done?" Only after `Hello`, like every type but `Hello`.
pub const T_POLL: u16 = 5;
/// Pulls the current `ClientConfig` snapshot from the host (W1-05).
pub const T_GET_CONFIG: u16 = 6;
/// Mouse pick of candidate/prediction index `index` (W1 stub, W2/W8 active).
pub const T_PICK: u16 = 7;
/// Switches engine ASCII mode (W1 stub, W3 active).
pub const T_SET_ASCII: u16 = 8;
/// Fetches in-memory diagnostic snapshot (strictly authorized to unpackaged Medium `shanjie-settings.exe`).
pub const T_GET_DIAG: u16 = 9;
/// Clears learned choice memory (authorized to `!app_container && !restricted && integrity >= MEDIUM_RID`; W1 stub returns `ok: false`).
pub const T_CLEAR_LEARNING: u16 = 10;
/// Candidate paging (`delta` must be `-1` or `+1`; W1 stub, W8 active).
pub const T_PAGE: u16 = 11;
/// Taskbar right-click menu action (closed enum `0..=10`; zero strings/paths/URLs on the wire; WIN-W12).
pub const T_MENU_ACTION: u16 = 12;

// Host to client.
pub const T_WELCOME: u16 = 0x81;
pub const T_REFUSE: u16 = 0x82;
pub const T_NOT_READY: u16 = 0x83;
pub const T_BUSY: u16 = 0x84;
pub const T_OUT: u16 = 0x85;
/// Reserved, never sent and never accepted: malformed at both ends.
pub const T_PUSHED: u16 = 0x86;
pub const T_POLLED: u16 = 0x87;
pub const T_CONFIG: u16 = 0x88;
pub const T_DIAG: u16 = 0x89;
pub const T_CLEARED: u16 = 0x8A;

/// `Refuse` reasons; a later code is only another number.
pub const REFUSE_PROTO: u32 = 1;
pub const REFUSE_LIMIT: u32 = 2;
pub const REFUSE_CLIENT: u32 = 3;

/// `ClientConfig.learning_status_flags` bits.
pub const LEARNING_STATUS_UNAVAILABLE: u8 = 1 << 0;
pub const LEARNING_STATUS_CANNOT_SAVE: u8 = 1 << 1;

/// `ClientConfig.loaded_packs_mask` valid bitmask (`0..=0x1F`, 5 word packs).
pub const LOADED_PACKS_MAX_MASK: u8 = 0x1F;

/// Per-connection `ClientConfig.app_chat_state` values (WIN-W12 S3).
pub const APP_CHAT_HIDDEN: u8 = 0;
pub const APP_CHAT_FORMAL: u8 = 1;
pub const APP_CHAT_CHAT: u8 = 2;

/// Closed enumeration of taskbar right-click menu actions carried by `T_MENU_ACTION` (WIN-W12 §1.3).
/// Zero strings, paths, URLs, or app names ever cross the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MenuAction {
    SetLayoutStandard = 0,
    SetLayoutEten = 1,
    ToggleDemoteSensitive = 2,
    TogglePrediction = 3,
    ToggleAbbreviation = 4,
    ToggleEnglish = 5,
    ToggleRerank = 6,
    ToggleThisAppChat = 7,
    OpenSettings = 8,
    OpenClearLearning = 9,
    OpenUpdatePage = 10,
}

impl MenuAction {
    pub const MAX: u8 = 10;

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::SetLayoutStandard),
            1 => Some(Self::SetLayoutEten),
            2 => Some(Self::ToggleDemoteSensitive),
            3 => Some(Self::TogglePrediction),
            4 => Some(Self::ToggleAbbreviation),
            5 => Some(Self::ToggleEnglish),
            6 => Some(Self::ToggleRerank),
            7 => Some(Self::ToggleThisAppChat),
            8 => Some(Self::OpenSettings),
            9 => Some(Self::OpenClearLearning),
            10 => Some(Self::OpenUpdatePage),
            _ => None,
        }
    }
}

/// Identifies a build. Compared, never a reason to refuse: FNV-1a of `SHANJIE_BUILD_ID` when the build sets it, else of the crate version.
pub const BUILD_HASH: u64 = fnv1a(match option_env!("SHANJIE_BUILD_ID") {
    Some(s) => s.as_bytes(),
    None => env!("CARGO_PKG_VERSION").as_bytes(),
});

const fn fnv1a(b: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

/// `\\.\pipe\<ids::IDS.pipe_prefix><user SID>-<session id>`, `shanjie-dev-` in the development build and `shanjie-` in the release build (§5.2).
/// No protocol version in the name: two ends of different versions still meet, so the host can answer `Refuse { 1 }`.
pub fn pipe_name(user_sid: &str, session: u32) -> String {
    format!(r"\\.\pipe\{}{user_sid}-{session}", ids::IDS.pipe_prefix)
}

/// Fixed-width, zero-string, zero-allocation configuration snapshot sent by the host in `Welcome` and `Config` (W1-05).
/// Every field range and reserved bit is strictly validated on decode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ClientConfig {
    pub config_gen: u64,
    /// 0 Mac / 1 Microsoft Zhuyin.
    pub key_scheme: u8,
    /// 0 Standard / 1 ETen.
    pub layout: u8,
    /// 0 Apple / 1 McBopomofo.
    pub punct_layout: u8,
    /// Effective 27-bit half-width punctuation mask (`0` when `HalfPunct == 0`; high 5 bits must be 0).
    pub half_punct_mask: u32,
    pub english: bool,
    pub shift_toggle: bool,
    /// 0 both / 1 right / 2 left.
    pub shift_side: u8,
    pub cjk_spacing: bool,
    pub prediction: bool,
    pub browser_first_syllable: bool,
    pub abbreviation: bool,
    pub candidate_vertical: bool,
    /// 0 auto / 1 chat / 2 formal.
    pub profile_mode: u8,
    pub diag_log: bool,
    /// 3-bit mask of rerank strengths offered by the loaded small model (`0..=7`).
    pub rerank_levels_mask: u8,
    /// bit0 `unavailable`, bit1 `cannot_save`; high 6 bits must be 0 (`0..=3`).
    pub learning_status_flags: u8,
    /// Whether sensitive-word demotion is enabled (`DemoteSensitive`).
    pub demote_sensitive: bool,
    /// Whether semantic reranking is enabled (`Rerank`).
    pub rerank: bool,
    /// 5-bit mask of word packs actually loaded in the live engine (`0..=0x1F`).
    pub loaded_packs_mask: u8,
    /// Per-connection chat/formal toggle state overlaid by the host (`0` hidden, `1` formal, `2` chat).
    pub app_chat_state: u8,
    /// Validated newer version `(major, minor, patch)` from `Update` subkey, or `(0, 0, 0)` when none.
    pub update_avail: (u16, u16, u16),
}

impl Default for ClientConfig {
    fn default() -> Self {
        settings::Settings::default().to_client_config(0, 0, LEARNING_STATUS_UNAVAILABLE)
    }
}

/// `ShanjieKey` of core/include/shanjie.h.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub kind: u32,
    pub ch: u32,
    pub modifiers: u32,
}

#[derive(PartialEq)]
pub enum ClientMsg {
    /// The first message of a connection (its protocol version is the header's). `pid`, `tid` and `app_id` are information, never authority.
    Hello { build_hash: u64, pid: u32, tid: u32, app_id: Vec<u16> },
    /// `ctx` means something only inside the connection that sends it: the host's owner is `(connection, ctx)`.
    Key { ctx: u64, key: Key, allow_learning: bool, left_context: Vec<u16> },
    Release { ctx: u64 },
    /// Sent after the DLL caught a panic.
    Reset { ctx: u64 },
    /// Asks for the result of the rerank of the composition this connection owns in `ctx`.
    Poll { ctx: u64, snap: u64 },
    /// Requests the host's latest `ClientConfig`.
    GetConfig,
    /// Mouse pick of index `index` in the current candidate/prediction list (W2/W8).
    Pick { ctx: u64, index: u32 },
    /// Switches ASCII mode for `ctx` (W3).
    SetAscii { ctx: u64, on: bool },
    /// Requests the in-memory diagnostic snapshot (strictly authorized).
    GetDiag,
    /// Requests clearing learned choice memory (strictly authorized; W4 backend).
    ClearLearning,
    /// Turns candidate page (`delta` must be `-1` or `+1`; W8).
    Page { ctx: u64, delta: i8 },
    /// Taskbar right-click menu action (`action` must be a valid `MenuAction` `0..=10`; W12).
    MenuAction { action: u8 },
}

/// The answer to a `Key` (or `Pick` / `SetAscii` / `Page`).
#[derive(Clone, PartialEq)]
pub struct Out {
    pub config_gen: u64,
    pub ran: bool,
    pub core_error: bool,
    pub took_over: bool,
    pub handled: bool,
    pub pending: bool,
    pub pred_pending: bool,
    pub commit: Vec<u16>,
    pub preedit: Vec<u16>,
    pub cursor_utf16: u32,
    pub candidate_selected: i32,
    pub candidate_first: u32,
    pub candidate_total: u32,
    pub candidate_vertical: u8,
    pub candidate_columns: u8,
    pub english_run_utf16_start: u32,
    pub english_run_utf16_len: u32,
    pub active_span_utf16_start: u32,
    pub active_span_utf16_len: u32,
    pub candidates: Vec<Vec<u16>>,
}

#[derive(PartialEq)]
pub enum ServerMsg {
    Welcome { build_hash: u64, config: ClientConfig },
    /// The layout of this message never changes across protocol versions: it is read whatever the header's version says.
    Refuse { reason: u32 },
    NotReady,
    Busy,
    Out(Out),
    Polled(Polled),
    Config(ClientConfig),
    Diag { clear_gen: u64, empty: bool, text: Vec<u16> },
    Cleared { ok: bool },
}

/// The answer to a `Poll`. `Idle` with `pending` false and `pred_pending` false is also the fixed answer to anyone who does not own the engine.
#[derive(PartialEq)]
pub struct Polled {
    pub config_gen: u64,
    pub pending: bool,
    pub pred_pending: bool,
    pub what: PollResult,
}

#[derive(PartialEq)]
pub enum PollResult {
    /// Nothing changed and nothing is being computed.
    Idle,
    /// A job of the asker is queued or running, or the engine was busy: ask again.
    Running,
    /// The rerank changed the composition: the whole composition as it is now (`commit` empty), and the number the next `Poll` hands back.
    Snapshot { snap: u64, out: Out },
}

// ---- encoding ----

struct Enc(Vec<u8>);

impl Enc {
    fn new(proto: u16, ty: u16, seq: u64) -> Self {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&proto.to_le_bytes());
        v.extend_from_slice(&ty.to_le_bytes());
        v.extend_from_slice(&seq.to_le_bytes());
        Self(v)
    }
    fn u8(&mut self, n: u8) {
        self.0.push(n);
    }
    fn flag(&mut self, b: bool) {
        self.0.push(b as u8);
    }
    fn u16(&mut self, n: u16) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn u32(&mut self, n: u32) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn u64(&mut self, n: u64) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn text(&mut self, s: &[u16]) {
        // A count that does not fit makes the message longer than MAX_LEN, which `finish` refuses.
        self.u32(s.len() as u32);
        for u in s {
            self.0.extend_from_slice(&u.to_le_bytes());
        }
    }
    fn config(&mut self, c: &ClientConfig) {
        self.u64(c.config_gen);
        self.u8(c.key_scheme);
        self.u8(c.layout);
        self.u8(c.punct_layout);
        self.u32(c.half_punct_mask);
        self.flag(c.english);
        self.flag(c.shift_toggle);
        self.u8(c.shift_side);
        self.flag(c.cjk_spacing);
        self.flag(c.prediction);
        self.flag(c.browser_first_syllable);
        self.flag(c.abbreviation);
        self.flag(c.candidate_vertical);
        self.u8(c.profile_mode);
        self.flag(c.diag_log);
        self.u8(c.rerank_levels_mask);
        self.u8(c.learning_status_flags);
        self.flag(c.demote_sensitive);
        self.flag(c.rerank);
        self.u8(c.loaded_packs_mask);
        self.u8(c.app_chat_state);
        self.u16(c.update_avail.0);
        self.u16(c.update_avail.1);
        self.u16(c.update_avail.2);
    }
    /// `None` when the message would be longer than `MAX_LEN`.
    fn finish(mut self) -> Option<Vec<u8>> {
        let n = self.0.len();
        if n > MAX_LEN {
            return None;
        }
        self.0[..4].copy_from_slice(&(n as u32).to_le_bytes());
        Some(self.0)
    }
}

pub fn encode_client(seq: u64, m: &ClientMsg) -> Option<Vec<u8>> {
    let ty = match m {
        ClientMsg::Hello { .. } => T_HELLO,
        ClientMsg::Key { .. } => T_KEY,
        ClientMsg::Release { .. } => T_RELEASE,
        ClientMsg::Reset { .. } => T_RESET,
        ClientMsg::Poll { .. } => T_POLL,
        ClientMsg::GetConfig => T_GET_CONFIG,
        ClientMsg::Pick { .. } => T_PICK,
        ClientMsg::SetAscii { .. } => T_SET_ASCII,
        ClientMsg::GetDiag => T_GET_DIAG,
        ClientMsg::ClearLearning => T_CLEAR_LEARNING,
        ClientMsg::Page { .. } => T_PAGE,
        ClientMsg::MenuAction { .. } => T_MENU_ACTION,
    };
    let mut e = Enc::new(PROTO, ty, seq);
    match m {
        ClientMsg::Hello { build_hash, pid, tid, app_id } => {
            e.u64(*build_hash);
            e.u32(*pid);
            e.u32(*tid);
            e.text(app_id);
        }
        ClientMsg::Key { ctx, key, allow_learning, left_context } => {
            e.u64(*ctx);
            e.u32(key.kind);
            e.u32(key.ch);
            e.u32(key.modifiers);
            e.flag(*allow_learning);
            e.text(left_context);
        }
        ClientMsg::Release { ctx } | ClientMsg::Reset { ctx } => e.u64(*ctx),
        ClientMsg::Poll { ctx, snap } => {
            e.u64(*ctx);
            e.u64(*snap);
        }
        ClientMsg::GetConfig | ClientMsg::GetDiag | ClientMsg::ClearLearning => {}
        ClientMsg::Pick { ctx, index } => {
            e.u64(*ctx);
            e.u32(*index);
        }
        ClientMsg::SetAscii { ctx, on } => {
            e.u64(*ctx);
            e.flag(*on);
        }
        ClientMsg::Page { ctx, delta } => {
            e.u64(*ctx);
            e.u8(*delta as u8);
        }
        ClientMsg::MenuAction { action } => {
            e.u8(*action);
        }
    }
    e.finish()
}

fn enc_out(e: &mut Enc, o: &Out) {
    e.u64(o.config_gen);
    e.flag(o.ran);
    e.flag(o.core_error);
    e.flag(o.took_over);
    e.flag(o.handled);
    e.flag(o.pending);
    e.flag(o.pred_pending);
    e.u32(o.cursor_utf16);
    e.u32(o.candidate_selected as u32);
    e.u32(o.candidate_first);
    e.u32(o.candidate_total);
    e.u8(o.candidate_vertical);
    e.u8(o.candidate_columns);
    e.u32(o.english_run_utf16_start);
    e.u32(o.english_run_utf16_len);
    e.u32(o.active_span_utf16_start);
    e.u32(o.active_span_utf16_len);
    e.text(&o.commit);
    e.text(&o.preedit);
    e.u32(o.candidates.len() as u32);
    for c in &o.candidates {
        e.text(c);
    }
}

pub fn encode_server(seq: u64, m: &ServerMsg) -> Option<Vec<u8>> {
    let ty = match m {
        ServerMsg::Welcome { .. } => T_WELCOME,
        ServerMsg::Refuse { .. } => T_REFUSE,
        ServerMsg::NotReady => T_NOT_READY,
        ServerMsg::Busy => T_BUSY,
        ServerMsg::Out(_) => T_OUT,
        ServerMsg::Polled(_) => T_POLLED,
        ServerMsg::Config(_) => T_CONFIG,
        ServerMsg::Diag { .. } => T_DIAG,
        ServerMsg::Cleared { .. } => T_CLEARED,
    };
    let mut e = Enc::new(PROTO, ty, seq);
    match m {
        ServerMsg::Welcome { build_hash, config } => {
            e.u64(*build_hash);
            e.config(config);
        }
        ServerMsg::Refuse { reason } => e.u32(*reason),
        ServerMsg::NotReady | ServerMsg::Busy => {}
        ServerMsg::Out(o) => enc_out(&mut e, o),
        ServerMsg::Polled(p) => {
            e.u8(match p.what {
                PollResult::Idle => 0,
                PollResult::Running => 1,
                PollResult::Snapshot { .. } => 2,
            });
            e.u64(p.config_gen);
            e.flag(p.pending);
            e.flag(p.pred_pending);
            if let PollResult::Snapshot { snap, out } = &p.what {
                e.u64(*snap);
                enc_out(&mut e, out);
            }
        }
        ServerMsg::Config(c) => e.config(c),
        ServerMsg::Diag { clear_gen, empty, text } => {
            e.u64(*clear_gen);
            e.flag(*empty);
            e.text(text);
        }
        ServerMsg::Cleared { ok } => e.flag(*ok),
    }
    e.finish()
}

// ---- decoding ----

struct Dec<'a>(&'a [u8]);

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn flag(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    /// A string may not run past what is left.
    fn text(&mut self) -> Option<Vec<u16>> {
        let n = self.u32()? as usize;
        let b = self.take(n.checked_mul(2)?)?;
        Some(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }
    /// Bounded UTF-16 string: refuses counts above `max_utf16` BEFORE allocating.
    fn text_bounded(&mut self, max_utf16: usize) -> Option<Vec<u16>> {
        let n = self.u32()? as usize;
        if n > max_utf16 {
            return None;
        }
        let b = self.take(n.checked_mul(2)?)?;
        Some(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }
    /// A list of at most `max` strings; each takes at least its four count bytes, so a count beyond `max` or beyond that is refused before allocating.
    fn texts(&mut self, max: usize) -> Option<Vec<Vec<u16>>> {
        let n = self.u32()? as usize;
        if n > max || n > self.0.len() / 4 {
            return None;
        }
        (0..n).map(|_| self.text()).collect()
    }
    fn config(&mut self) -> Option<ClientConfig> {
        let config_gen = self.u64()?;
        let key_scheme = self.u8().filter(|&v| v <= 1)?;
        let layout = self.u8().filter(|&v| v <= 1)?;
        let punct_layout = self.u8().filter(|&v| v <= 1)?;
        let half_punct_mask = self.u32().filter(|&v| v <= settings::HALF_PUNCT_ALL_MASK)?;
        let english = self.flag()?;
        let shift_toggle = self.flag()?;
        let shift_side = self.u8().filter(|&v| v <= 2)?;
        let cjk_spacing = self.flag()?;
        let prediction = self.flag()?;
        let browser_first_syllable = self.flag()?;
        let abbreviation = self.flag()?;
        let candidate_vertical = self.flag()?;
        let profile_mode = self.u8().filter(|&v| v <= 2)?;
        let diag_log = self.flag()?;
        let rerank_levels_mask = self.u8().filter(|&v| v <= 7)?;
        let learning_status_flags = self.u8().filter(|&v| v <= 3)?;
        let demote_sensitive = self.flag()?;
        let rerank = self.flag()?;
        let loaded_packs_mask = self.u8().filter(|&v| v <= LOADED_PACKS_MAX_MASK)?;
        let app_chat_state = self.u8().filter(|&v| v <= APP_CHAT_CHAT)?;
        let update_avail = (self.u16()?, self.u16()?, self.u16()?);
        Some(ClientConfig {
            config_gen,
            key_scheme,
            layout,
            punct_layout,
            half_punct_mask,
            english,
            shift_toggle,
            shift_side,
            cjk_spacing,
            prediction,
            browser_first_syllable,
            abbreviation,
            candidate_vertical,
            profile_mode,
            diag_log,
            rerank_levels_mask,
            learning_status_flags,
            demote_sensitive,
            rerank,
            loaded_packs_mask,
            app_chat_state,
            update_avail,
        })
    }
    fn out(&mut self) -> Option<Out> {
        Some(Out {
            config_gen: self.u64()?,
            ran: self.flag()?,
            core_error: self.flag()?,
            took_over: self.flag()?,
            handled: self.flag()?,
            pending: self.flag()?,
            pred_pending: self.flag()?,
            cursor_utf16: self.u32()?,
            candidate_selected: self.u32()? as i32,
            candidate_first: self.u32()?,
            candidate_total: self.u32()?,
            candidate_vertical: self.u8()?,
            candidate_columns: self.u8()?,
            english_run_utf16_start: self.u32()?,
            english_run_utf16_len: self.u32()?,
            active_span_utf16_start: self.u32()?,
            active_span_utf16_len: self.u32()?,
            commit: self.text()?,
            preedit: self.text()?,
            candidates: self.texts(CAND_MAX)?,
        })
    }
    /// No bytes may be left over.
    fn end<T>(&self, v: T) -> Option<T> {
        self.0.is_empty().then_some(v)
    }
}

pub struct Header {
    pub proto: u16,
    pub ty: u16,
    pub seq: u64,
}

/// The length a message announces in its first four bytes, if it is within bounds (16 bytes to 64 KiB). Read these four bytes,
/// check, and only then allocate and read the rest.
pub fn frame_len(prefix: [u8; 4]) -> Option<usize> {
    let n = u32::from_le_bytes(prefix) as usize;
    (HEADER_LEN..=MAX_LEN).contains(&n).then_some(n)
}

/// The header of one complete message; `len` must equal the number of bytes given.
pub fn header(frame: &[u8]) -> Option<Header> {
    let mut d = Dec(frame);
    let len = d.u32()? as usize;
    if len != frame.len() || !(HEADER_LEN..=MAX_LEN).contains(&len) {
        return None;
    }
    Some(Header { proto: d.u16()?, ty: d.u16()?, seq: d.u64()? })
}

/// A message to the host: only the client types, only the current protocol version.
pub fn decode_client(frame: &[u8]) -> Option<(u64, ClientMsg)> {
    let h = header(frame)?;
    if h.proto != PROTO {
        return None;
    }
    let mut d = Dec(&frame[HEADER_LEN..]);
    let m = match h.ty {
        T_HELLO => {
            let build_hash = d.u64()?;
            let pid = d.u32()?;
            let tid = d.u32()?;
            let app_id = d.text_bounded(APP_ID_MAX_UTF16)?;
            if !line_text_ok(&app_id) {
                return None;
            }
            ClientMsg::Hello { build_hash, pid, tid, app_id }
        }
        T_KEY => {
            let ctx = d.u64()?;
            let key = Key { kind: d.u32()?, ch: d.u32()?, modifiers: d.u32()? };
            let allow_learning = d.flag()?;
            let left_context = d.text_bounded(LEFT_MAX_UTF16)?;
            if !line_text_ok(&left_context) {
                return None;
            }
            ClientMsg::Key { ctx, key, allow_learning, left_context }
        }
        T_RELEASE => ClientMsg::Release { ctx: d.u64()? },
        T_RESET => ClientMsg::Reset { ctx: d.u64()? },
        T_POLL => ClientMsg::Poll { ctx: d.u64()?, snap: d.u64()? },
        T_GET_CONFIG => ClientMsg::GetConfig,
        T_PICK => ClientMsg::Pick { ctx: d.u64()?, index: d.u32()? },
        T_SET_ASCII => ClientMsg::SetAscii { ctx: d.u64()?, on: d.flag()? },
        T_GET_DIAG => ClientMsg::GetDiag,
        T_CLEAR_LEARNING => ClientMsg::ClearLearning,
        T_PAGE => {
            let ctx = d.u64()?;
            let delta = d.u8()? as i8;
            if delta != -1 && delta != 1 {
                return None;
            }
            ClientMsg::Page { ctx, delta }
        }
        T_MENU_ACTION => {
            let action = d.u8()?;
            MenuAction::from_u8(action)?;
            ClientMsg::MenuAction { action }
        }
        _ => return None,
    };
    d.end((h.seq, m))
}

/// A message to the client: only the host types. `Refuse` is read at any protocol version (its layout is frozen); every other type
/// only at the current one. `T_PUSHED` is malformed at both ends.
pub fn decode_server(frame: &[u8]) -> Option<(u64, ServerMsg)> {
    let h = header(frame)?;
    if h.proto != PROTO && h.ty != T_REFUSE {
        return None;
    }
    let mut d = Dec(&frame[HEADER_LEN..]);
    let m = match h.ty {
        T_WELCOME => ServerMsg::Welcome { build_hash: d.u64()?, config: d.config()? },
        T_REFUSE => ServerMsg::Refuse { reason: d.u32()? },
        T_NOT_READY => ServerMsg::NotReady,
        T_BUSY => ServerMsg::Busy,
        T_OUT => ServerMsg::Out(d.out()?),
        T_POLLED => {
            let kind = d.u8()?;
            let config_gen = d.u64()?;
            let pending = d.flag()?;
            let pred_pending = d.flag()?;
            let what = match kind {
                0 => PollResult::Idle,
                1 => PollResult::Running,
                2 => PollResult::Snapshot { snap: d.u64()?, out: d.out()? },
                _ => return None,
            };
            ServerMsg::Polled(Polled { config_gen, pending, pred_pending, what })
        }
        T_CONFIG => ServerMsg::Config(d.config()?),
        T_DIAG => {
            let clear_gen = d.u64()?;
            let empty = d.flag()?;
            let text = d.text_bounded(DIAG_MAX_UTF16)?;
            if (empty && !text.is_empty()) || !diag_text_ok(&text) {
                return None;
            }
            ServerMsg::Diag { clear_gen, empty, text }
        }
        T_CLEARED => ServerMsg::Cleared { ok: d.flag()? },
        _ => return None,
    };
    d.end((h.seq, m))
}

/// What the host does with one message of a connection.
pub enum Accept {
    Msg(u64, ClientMsg),
    /// The first message is a `Hello` of another protocol version: answer `Refuse { 1 }` (with this seq), then drop the connection.
    VersionMismatch(u64),
    /// Drop the connection without an answer.
    Drop,
}

/// The host's side of one connection: the first message is a `Hello`, and there is exactly one.
#[derive(Default)]
pub struct HostSession {
    greeted: bool,
}

impl HostSession {
    pub fn accept(&mut self, frame: &[u8]) -> Accept {
        let Some(h) = header(frame) else { return Accept::Drop };
        if !self.greeted {
            if h.ty != T_HELLO {
                return Accept::Drop;
            }
            if h.proto != PROTO {
                return Accept::VersionMismatch(h.seq);
            }
        }
        match decode_client(frame) {
            Some((_, ClientMsg::Hello { .. })) if self.greeted => Accept::Drop,
            Some((seq, m)) => {
                self.greeted = true;
                Accept::Msg(seq, m)
            }
            None => Accept::Drop,
        }
    }
}

/// The client's own checks of an `Out`, beyond parsing (WIN-W1 §1.2):
/// - caret within `preedit`, no control characters in `commit` or `preedit`;
/// - `candidate_vertical <= 2`, `candidate_columns` in `{0, 3, 9}`, `candidates.len() <= CAND_MAX`;
/// - `english_run_utf16_*` and `active_span_utf16_*` fit within `preedit.len()` using `u64` widened addition;
/// - empty candidates: `candidate_selected == -1 && candidate_first == 0 && candidate_total == 0 && candidate_columns == 0`;
/// - passive prediction row (`candidate_selected == -1 && !candidates.is_empty()`):
///   `candidates.len() <= 9 && candidate_first == 0 && candidate_total == candidates.len() as u32 && candidate_columns == 0 && (candidate_vertical == 0 || candidate_vertical == 2) && !preedit.is_empty() && candidates.iter().all(|c| cand_ok(c))`;
/// - open window / entered prediction row (`candidate_selected >= 0`):
///   `0 <= candidate_selected < candidates.len()`, `!preedit.is_empty()`, `u64(candidate_first) + candidates.len() <= u64(candidate_total)`, and `cand_ok` on every candidate;
/// - any other negative `candidate_selected < -1` is rejected.
pub fn out_ok(o: &Out) -> bool {
    if o.cursor_utf16 as usize > o.preedit.len() || !text_ok(&o.commit) || !text_ok(&o.preedit) {
        return false;
    }
    if o.candidate_vertical > 2 || !matches!(o.candidate_columns, 0 | 3 | 9) {
        return false;
    }
    let pre_len = o.preedit.len() as u64;
    if u64::from(o.english_run_utf16_start) + u64::from(o.english_run_utf16_len) > pre_len {
        return false;
    }
    if u64::from(o.active_span_utf16_start) + u64::from(o.active_span_utf16_len) > pre_len {
        return false;
    }
    let n = o.candidates.len();
    if n > CAND_MAX {
        return false;
    }
    if o.candidates.is_empty() {
        return o.candidate_selected == -1 && o.candidate_first == 0 && o.candidate_total == 0 && o.candidate_columns == 0;
    }
    if o.candidate_selected == -1 {
        return n <= 9
            && o.candidate_first == 0
            && o.candidate_total == n as u32
            && o.candidate_columns == 0
            && (o.candidate_vertical == 0 || o.candidate_vertical == 2)
            && !o.preedit.is_empty()
            && o.candidates.iter().all(|c| cand_ok(c));
    }
    // Any negative number other than -1 fails conversion.
    let Ok(sel) = usize::try_from(o.candidate_selected) else { return false };
    sel < n && !o.preedit.is_empty() && u64::from(o.candidate_first) + n as u64 <= u64::from(o.candidate_total) && o.candidates.iter().all(|c| cand_ok(c))
}

/// The client's checks of the `Out` inside a `Polled` snapshot, beyond `out_ok` (WIN-W1 §1.2):
/// ran, no core error, no takeover, empty commit, non-empty preedit, and `candidate_selected == -1` (allows passive prediction row).
pub fn snapshot_ok(o: &Out) -> bool {
    out_ok(o) && o.ran && !o.core_error && !o.took_over && o.commit.is_empty() && !o.preedit.is_empty() && o.candidate_selected == -1
}

/// One candidate text of `out_ok`.
fn cand_ok(c: &[u16]) -> bool {
    !c.is_empty()
        && c.len() <= CAND_MAX_UTF16
        && text_ok(c)
        && char::decode_utf16(c.iter().copied()).all(|c| c.is_ok_and(|c| !matches!(c, '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')))
}

/// Valid UTF-16 with no C0 or C1 control character (U+0000 to U+001F, U+007F to U+009F).
pub fn text_ok(s: &[u16]) -> bool {
    char::decode_utf16(s.iter().copied()).all(|c| c.is_ok_and(|c| !c.is_control()))
}

/// Single-line UTF-16 text: valid UTF-16, no NUL / C0 / C1 controls, and no U+2028 / U+2029 line/paragraph separators.
pub fn line_text_ok(s: &[u16]) -> bool {
    char::decode_utf16(s.iter().copied()).all(|c| c.is_ok_and(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}')))
}

/// Diagnostic text: valid UTF-16 allowing `'\n'`, rejecting NUL, lone surrogates, and all other C0/C1 control characters.
pub fn diag_text_ok(s: &[u16]) -> bool {
    char::decode_utf16(s.iter().copied()).all(|c| c.is_ok_and(|c| c == '\n' || !c.is_control()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn cfg() -> ClientConfig {
        ClientConfig {
            config_gen: 7,
            key_scheme: 1,
            layout: 0,
            punct_layout: 1,
            half_punct_mask: settings::HALF_PUNCT_DEFAULT_MASK,
            english: true,
            shift_toggle: true,
            shift_side: 2,
            cjk_spacing: true,
            prediction: true,
            browser_first_syllable: true,
            abbreviation: false,
            candidate_vertical: true,
            profile_mode: 2,
            diag_log: true,
            rerank_levels_mask: 7,
            learning_status_flags: 1,
            demote_sensitive: true,
            rerank: true,
            loaded_packs_mask: 0x1D,
            app_chat_state: APP_CHAT_CHAT,
            update_avail: (1, 2, 3),
        }
    }

    fn out() -> Out {
        Out {
            config_gen: 3,
            ran: true,
            core_error: false,
            took_over: true,
            handled: true,
            pending: true,
            pred_pending: false,
            commit: w("你好"),
            preedit: w("ㄋㄧ"),
            cursor_utf16: 2,
            candidate_selected: -1,
            candidate_first: 0,
            candidate_total: 0,
            candidate_vertical: 0,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: vec![],
        }
    }

    /// An `Out` with a candidate window open: `n` candidates of one character each, the second selected, the window at `first` of `total`.
    fn open_out(n: usize, first: u32, total: u32) -> Out {
        let mut o = out();
        o.candidates = (0..n).map(|i| vec![0x4e00 + i as u16]).collect();
        o.candidate_selected = 1.min(n as i32 - 1);
        o.candidate_first = first;
        o.candidate_total = total;
        o.candidate_vertical = 1;
        o
    }

    fn clients() -> Vec<ClientMsg> {
        vec![
            ClientMsg::Hello { build_hash: BUILD_HASH, pid: 1234, tid: 5678, app_id: w("notepad.exe") },
            ClientMsg::Key { ctx: u64::MAX, key: Key { kind: 1, ch: 's' as u32, modifiers: 1 | 2 | 16 }, allow_learning: true, left_context: w("前面文字") },
            ClientMsg::Release { ctx: 7 },
            ClientMsg::Reset { ctx: 0 },
            ClientMsg::Poll { ctx: u64::MAX - 1, snap: 0 },
            ClientMsg::Poll { ctx: 3, snap: u64::MAX },
            ClientMsg::GetConfig,
            ClientMsg::Pick { ctx: 9, index: 2 },
            ClientMsg::SetAscii { ctx: 9, on: true },
            ClientMsg::GetDiag,
            ClientMsg::ClearLearning,
            ClientMsg::Page { ctx: 9, delta: -1 },
            ClientMsg::Page { ctx: 9, delta: 1 },
            ClientMsg::MenuAction { action: MenuAction::SetLayoutStandard as u8 },
            ClientMsg::MenuAction { action: MenuAction::ToggleThisAppChat as u8 },
            ClientMsg::MenuAction { action: MenuAction::OpenUpdatePage as u8 },
        ]
    }

    fn snapshot() -> Out {
        Out { took_over: false, commit: vec![], preedit: w("我等一下再過去"), cursor_utf16: 7, ..out() }
    }

    fn servers() -> Vec<ServerMsg> {
        let mut with_candidates = out();
        with_candidates.candidates = vec![w("你"), w("尼"), w("妳")];
        with_candidates.candidate_selected = 2;
        with_candidates.candidate_first = 9;
        with_candidates.candidate_total = 30;
        with_candidates.candidate_vertical = 1;
        vec![
            ServerMsg::Welcome { build_hash: 42, config: cfg() },
            ServerMsg::Refuse { reason: REFUSE_LIMIT },
            ServerMsg::NotReady,
            ServerMsg::Busy,
            ServerMsg::Out(out()),
            ServerMsg::Out(with_candidates),
            ServerMsg::Polled(Polled { config_gen: 1, pending: false, pred_pending: false, what: PollResult::Idle }),
            ServerMsg::Polled(Polled { config_gen: 2, pending: true, pred_pending: false, what: PollResult::Idle }),
            ServerMsg::Polled(Polled { config_gen: 3, pending: true, pred_pending: true, what: PollResult::Running }),
            ServerMsg::Polled(Polled { config_gen: 4, pending: true, pred_pending: false, what: PollResult::Snapshot { snap: 1, out: snapshot() } }),
            ServerMsg::Polled(Polled { config_gen: 5, pending: false, pred_pending: true, what: PollResult::Snapshot { snap: u64::MAX, out: snapshot() } }),
            ServerMsg::Config(cfg()),
            ServerMsg::Diag { clear_gen: 3, empty: true, text: vec![] },
            ServerMsg::Diag { clear_gen: 4, empty: false, text: w("line1\nline2\n") },
            ServerMsg::Cleared { ok: false },
            ServerMsg::Cleared { ok: true },
        ]
    }

    fn set_proto(frame: &mut [u8], p: u16) {
        frame[4..6].copy_from_slice(&p.to_le_bytes());
    }

    #[test]
    fn every_type_round_trips() {
        for (i, m) in clients().iter().enumerate() {
            let f = encode_client(i as u64 + 9, m).unwrap();
            assert!(frame_len(f[..4].try_into().unwrap()) == Some(f.len()));
            let (seq, back) = decode_client(&f).expect("client message decodes");
            assert!(seq == i as u64 + 9 && back == *m, "client message {i}");
        }
        for (i, m) in servers().iter().enumerate() {
            let f = encode_server(i as u64, m).unwrap();
            let (seq, back) = decode_server(&f).expect("server message decodes");
            assert!(seq == i as u64 && back == *m, "server message {i}");
        }
    }

    #[test]
    fn length_bounds_are_checked_before_anything_else() {
        assert!(frame_len(15u32.to_le_bytes()).is_none());
        assert!(frame_len(16u32.to_le_bytes()) == Some(16));
        assert!(frame_len((64 * 1024u32).to_le_bytes()) == Some(65536));
        assert!(frame_len((64 * 1024 + 1u32).to_le_bytes()).is_none());
        assert!(frame_len(u32::MAX.to_le_bytes()).is_none());
        let mut f = encode_client(1, &ClientMsg::Release { ctx: 1 }).unwrap();
        f.push(0);
        assert!(header(&f).is_none() && decode_client(&f).is_none());
        let mut big = out();
        big.commit = vec![0x4f60; 33 * 1024];
        assert!(encode_server(1, &ServerMsg::Out(big)).is_none());
    }

    #[test]
    fn truncated_or_padded_bodies_are_refused() {
        for m in clients() {
            let f = encode_client(1, &m).unwrap();
            for cut in HEADER_LEN..f.len() {
                let mut g = f[..cut].to_vec();
                g[..4].copy_from_slice(&(cut as u32).to_le_bytes());
                assert!(decode_client(&g).is_none(), "truncated client body refused");
            }
            let mut g = f.clone();
            g.push(0);
            let n = g.len() as u32;
            g[..4].copy_from_slice(&n.to_le_bytes());
            assert!(decode_client(&g).is_none(), "trailing byte refused");
        }
        for m in servers() {
            let f = encode_server(1, &m).unwrap();
            for cut in HEADER_LEN..f.len() {
                let mut g = f[..cut].to_vec();
                g[..4].copy_from_slice(&(cut as u32).to_le_bytes());
                assert!(decode_server(&g).is_none(), "truncated server body refused");
            }
            let mut g = f.clone();
            g.push(0);
            let n = g.len() as u32;
            g[..4].copy_from_slice(&n.to_le_bytes());
            assert!(decode_server(&g).is_none(), "trailing byte refused");
        }
    }

    #[test]
    fn types_are_white_listed_per_direction() {
        for m in servers() {
            assert!(decode_client(&encode_server(1, &m).unwrap()).is_none());
        }
        for m in clients() {
            assert!(decode_server(&encode_client(1, &m).unwrap()).is_none());
        }
        let mut f = encode_client(1, &ClientMsg::Reset { ctx: 1 }).unwrap();
        f[6..8].copy_from_slice(&99u16.to_le_bytes());
        assert!(decode_client(&f).is_none());
    }

    #[test]
    fn proto_6_version_and_refuse_and_pushed() {
        assert!(PROTO == 6);
        // Frozen Refuse layout: header + u32.
        let f = encode_server(7, &ServerMsg::Refuse { reason: REFUSE_PROTO }).unwrap();
        let mut want = vec![20, 0, 0, 0, 6, 0, 0x82, 0];
        want.extend_from_slice(&7u64.to_le_bytes());
        want.extend_from_slice(&1u32.to_le_bytes());
        assert!(f == want);
        // PROTO 5 Hello gets VersionMismatch (Refuse { 1 }), and PROTO 6 client reads PROTO 5 Refuse { 1 }.
        for old_proto in [4u16, 5u16] {
            let mut hello = encode_client(9, &ClientMsg::Hello { build_hash: 1, pid: 2, tid: 3, app_id: vec![] }).unwrap();
            set_proto(&mut hello, old_proto);
            assert!(matches!(HostSession::default().accept(&hello), Accept::VersionMismatch(9)));
            let mut refuse = f.clone();
            set_proto(&mut refuse, old_proto);
            assert!(decode_server(&refuse) == Some((7, ServerMsg::Refuse { reason: REFUSE_PROTO })));
        }
        // T_PUSHED rejected at both ends.
        for body in [&[][..], &[1, 2, 3][..]] {
            let mut f = encode_server(1, &ServerMsg::Busy).unwrap();
            f[6..8].copy_from_slice(&T_PUSHED.to_le_bytes());
            f.extend_from_slice(body);
            let n = f.len() as u32;
            f[..4].copy_from_slice(&n.to_le_bytes());
            assert!(header(&f).is_some() && decode_server(&f).is_none());
            assert!(decode_client(&f).is_none());
        }
    }

    #[test]
    fn page_and_menu_action_tags_are_distinct_and_menu_action_is_closed_enum() {
        assert_eq!(T_PAGE, 0x0B);
        assert_eq!(T_MENU_ACTION, 0x0C);
        assert_ne!(T_PAGE, T_MENU_ACTION);

        // T_PAGE and T_MENU_ACTION round-trip independently without colliding.
        let fp = encode_client(10, &ClientMsg::Page { ctx: 42, delta: -1 }).unwrap();
        assert_eq!(header(&fp).unwrap().ty, T_PAGE);
        assert!(decode_client(&fp) == Some((10, ClientMsg::Page { ctx: 42, delta: -1 })));

        for action in 0..=MenuAction::MAX {
            assert!(MenuAction::from_u8(action).is_some(), "valid MenuAction {action}");
            let fm = encode_client(100 + u64::from(action), &ClientMsg::MenuAction { action }).unwrap();
            assert_eq!(header(&fm).unwrap().ty, T_MENU_ACTION);
            assert_eq!(fm.len(), HEADER_LEN + 1);
            assert!(decode_client(&fm) == Some((100 + u64::from(action), ClientMsg::MenuAction { action })));
        }
        for bad in (MenuAction::MAX + 1)..=u8::MAX {
            assert!(MenuAction::from_u8(bad).is_none(), "invalid MenuAction {bad}");
            let fm = encode_client(200, &ClientMsg::MenuAction { action: bad }).unwrap();
            assert!(decode_client(&fm).is_none(), "unknown MenuAction {bad} must be rejected at decode");
        }
    }

    #[test]
    fn client_config_rejects_every_out_of_range_field() {
        let base = cfg();
        assert!(decode_server(&encode_server(1, &ServerMsg::Config(base)).unwrap()).is_some());
        let bad: [fn(&mut ClientConfig); 13] = [
            |c| c.key_scheme = 2,
            |c| c.layout = 2,
            |c| c.punct_layout = 2,
            |c| c.half_punct_mask = 0x0800_0000,
            |c| c.shift_side = 3,
            |c| c.profile_mode = 3,
            |c| c.rerank_levels_mask = 8,
            |c| c.learning_status_flags = 4,
            |c| c.learning_status_flags = 0x80,
            |c| c.loaded_packs_mask = 0x20,
            |c| c.loaded_packs_mask = 0xFF,
            |c| c.app_chat_state = 3,
            |c| c.app_chat_state = 0xFF,
        ];
        for (i, mutate) in bad.iter().enumerate() {
            let mut c = base;
            mutate(&mut c);
            let f = encode_server(1, &ServerMsg::Config(c)).unwrap();
            assert!(decode_server(&f).is_none(), "bad ClientConfig {i}");
            let fw = encode_server(1, &ServerMsg::Welcome { build_hash: 1, config: c }).unwrap();
            assert!(decode_server(&fw).is_none(), "bad Welcome ClientConfig {i}");
        }
        // Invalid bool bytes in ClientConfig (english, demote_sensitive, rerank).
        for offset in [15usize, 27, 28] {
            let mut f = encode_server(1, &ServerMsg::Config(base)).unwrap();
            f[HEADER_LEN + offset] = 2;
            assert!(decode_server(&f).is_none(), "invalid bool at body offset {offset} in ClientConfig");
        }
    }

    #[test]
    fn bounded_strings_and_page_delta_and_diag_checks() {
        // Hello app_id > 256 or control char / lone surrogate rejected.
        let big_app = encode_client(1, &ClientMsg::Hello { build_hash: 1, pid: 1, tid: 1, app_id: vec![b'a' as u16; APP_ID_MAX_UTF16 + 1] }).unwrap();
        assert!(decode_client(&big_app).is_none(), "app_id > 256");
        for bad in [vec![0u16], vec![0xD800u16], w("a\nb"), w("a\u{2028}b"), w("a\u{2029}b")] {
            let f = encode_client(1, &ClientMsg::Hello { build_hash: 1, pid: 1, tid: 1, app_id: bad.clone() }).unwrap();
            assert!(decode_client(&f).is_none(), "bad app_id");
            let fk = encode_client(1, &ClientMsg::Key { ctx: 1, key: Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, allow_learning: false, left_context: bad }).unwrap();
            assert!(decode_client(&fk).is_none(), "bad left_context");
        }
        let big_left = encode_client(1, &ClientMsg::Key { ctx: 1, key: Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, allow_learning: false, left_context: vec![0x4e00; LEFT_MAX_UTF16 + 1] }).unwrap();
        assert!(decode_client(&big_left).is_none(), "left_context > 256");
        // Page delta only -1 or +1.
        for bad_delta in [0i8, 2, -2, 127, -128] {
            let f = encode_client(1, &ClientMsg::Page { ctx: 1, delta: bad_delta }).unwrap();
            assert!(decode_client(&f).is_none(), "bad page delta {bad_delta}");
        }
        // Diag: empty=true with non-empty text, control char other than \n, lone surrogate, > 16384 rejected.
        let f_empty_nonempty = encode_server(1, &ServerMsg::Diag { clear_gen: 1, empty: true, text: w("x") }).unwrap();
        assert!(decode_server(&f_empty_nonempty).is_none(), "empty=true with text");
        let f_bad_ctrl = encode_server(1, &ServerMsg::Diag { clear_gen: 1, empty: false, text: w("ok\r\n") }).unwrap();
        assert!(decode_server(&f_bad_ctrl).is_none(), "CR control in diag");
        let f_surr = encode_server(1, &ServerMsg::Diag { clear_gen: 1, empty: false, text: vec![0xD800] }).unwrap();
        assert!(decode_server(&f_surr).is_none(), "lone surrogate in diag");
        let f_big = encode_server(1, &ServerMsg::Diag { clear_gen: 1, empty: false, text: vec![b'a' as u16; DIAG_MAX_UTF16 + 1] }).unwrap();
        assert!(decode_server(&f_big).is_none(), "diag > 16384");
    }

    #[test]
    fn cand_max_45_and_out_ok_strict_checks() {
        // 45 candidates allowed, 46 refused at decode.
        let f45 = encode_server(1, &ServerMsg::Out(open_out(CAND_MAX, 0, 100))).unwrap();
        assert!(decode_server(&f45).is_some());
        let mut o46 = open_out(CAND_MAX + 1, 0, 100);
        o46.candidate_selected = 0;
        let f46 = encode_server(1, &ServerMsg::Out(o46)).unwrap();
        assert!(decode_server(&f46).is_none(), "46 candidates refused at decode");

        // u32::MAX overflow checks on english_run_utf16_* and active_span_utf16_*.
        let mut o = out();
        o.english_run_utf16_start = u32::MAX;
        o.english_run_utf16_len = 2;
        assert!(!out_ok(&o), "english_run u32 overflow refused");
        let mut o = out();
        o.active_span_utf16_start = u32::MAX;
        o.active_span_utf16_len = 2;
        assert!(!out_ok(&o), "active_span u32 overflow refused");

        // Empty candidates requires candidate_columns == 0.
        let mut o = out();
        o.candidate_columns = 9;
        assert!(!out_ok(&o), "empty candidates with columns != 0 refused");

        // Invalid candidate_vertical / candidate_columns.
        let mut o = out();
        o.candidate_vertical = 3;
        assert!(!out_ok(&o));
        let mut o = open_out(3, 0, 3);
        o.candidate_columns = 4;
        assert!(!out_ok(&o));
        o.candidate_columns = 3;
        assert!(out_ok(&o));
        o.candidate_columns = 9;
        assert!(out_ok(&o));

        // Passive prediction row checks (candidate_selected == -1 && !candidates.is_empty()).
        let mut pred = out();
        pred.candidates = vec![w("你好"), w("你們")];
        pred.candidate_selected = -1;
        pred.candidate_first = 0;
        pred.candidate_total = 2;
        pred.candidate_columns = 0;
        pred.candidate_vertical = 2;
        assert!(out_ok(&pred));
        pred.candidate_vertical = 0;
        assert!(out_ok(&pred));
        // Passive prediction row rejects candidate_vertical == 1.
        pred.candidate_vertical = 1;
        assert!(!out_ok(&pred), "passive pred row cannot have candidate_vertical == 1");
        // Passive prediction row rejects bad candidate string via cand_ok.
        let mut pred_bad = pred.clone();
        pred_bad.candidate_vertical = 2;
        pred_bad.candidates[0] = w("壞\u{202E}");
        assert!(!out_ok(&pred_bad), "passive pred row runs cand_ok");
        pred_bad.candidates[0] = vec![];
        assert!(!out_ok(&pred_bad), "passive pred row rejects empty candidate");
        // Passive prediction row rejects > 9 items, first != 0, total != len, columns != 0, empty preedit.
        let mut pred10 = out();
        pred10.candidates = (0..10).map(|i| vec![0x4e00 + i as u16]).collect();
        pred10.candidate_total = 10;
        assert!(!out_ok(&pred10), "passive pred row > 9");
        let mut pred_col = pred.clone();
        pred_col.candidate_vertical = 0;
        pred_col.candidate_columns = 3;
        assert!(!out_ok(&pred_col), "passive pred row columns != 0");
        // snapshot_ok allows passive prediction row.
        let mut snap_pred = snapshot();
        snap_pred.candidates = vec![w("明天")];
        snap_pred.candidate_total = 1;
        snap_pred.candidate_vertical = 2;
        assert!(snapshot_ok(&snap_pred));
    }

    #[test]
    fn host_session_requires_single_hello_first() {
        let hello = encode_client(1, &clients().remove(0)).unwrap();
        let get_cfg = encode_client(2, &ClientMsg::GetConfig).unwrap();
        let mut s = HostSession::default();
        assert!(matches!(s.accept(&get_cfg), Accept::Drop), "GetConfig before Hello drops");
        let mut s = HostSession::default();
        assert!(matches!(s.accept(&hello), Accept::Msg(1, ClientMsg::Hello { .. })));
        assert!(matches!(s.accept(&get_cfg), Accept::Msg(2, ClientMsg::GetConfig)));
        assert!(matches!(s.accept(&hello), Accept::Drop), "second Hello drops");
    }

    #[test]
    fn the_pipe_name_has_no_version() {
        let prefix = if cfg!(feature = "release-ids") { "shanjie-" } else { "shanjie-dev-" };
        assert!(pipe_name("S-1-5-21-1-2-3-1001", 1) == format!(r"\\.\pipe\{prefix}S-1-5-21-1-2-3-1001-1"));
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn decode_all(f: &[u8]) {
        let _ = header(f);
        let _ = decode_client(f);
        let _ = decode_server(f);
        let _ = HostSession::default().accept(f);
        match decode_server(f) {
            Some((_, ServerMsg::Out(o))) | Some((_, ServerMsg::Polled(Polled { what: PollResult::Snapshot { out: o, .. }, .. }))) => {
                let _ = out_ok(&o);
                let _ = snapshot_ok(&o);
            }
            _ => {}
        }
        if f.len() >= 4 {
            let _ = frame_len(f[..4].try_into().unwrap());
        }
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        let valid: Vec<Vec<u8>> = clients().iter().map(|m| encode_client(1, m).unwrap()).chain(servers().iter().map(|m| encode_server(1, m).unwrap())).collect();
        for _ in 0..200_000 {
            let mut f: Vec<u8> = match r.below(3) {
                0 => (0..r.below(80)).map(|_| r.next() as u8).collect(),
                1 => {
                    let mut f = valid[r.below(valid.len())].clone();
                    for _ in 0..1 + r.below(4) {
                        let i = r.below(f.len());
                        f[i] = r.next() as u8;
                    }
                    f
                }
                _ => {
                    let mut f = valid[r.below(valid.len())][..HEADER_LEN].to_vec();
                    f.extend((0..r.below(64)).map(|_| r.next() as u8));
                    f
                }
            };
            if r.below(2) == 0 && f.len() >= 4 {
                let n = f.len() as u32;
                f[..4].copy_from_slice(&n.to_le_bytes());
            }
            decode_all(&f);
        }
    }
}
