//! docs/spec/windows-tip.md §5.11 item 10, against a real server: the production `server::start` on a test pipe name with
//! the real engine (the models of data/, fetched by scripts/fetch-models.sh as for the core's tests), and a client that opens the pipe
//! with the text service's access and identification-only flags. The tests that use the server share it and the rate limit of this process
//! (one PID), so they run one at a time. The candidate window tests (docs/spec/windows-tip.md §3.15) also drive the core directly (`Direct`: the engine
//! of `engine::load`, the host's own build, no pipe) to say what the host must hand over, and to check the DLL's key predicate against it.
use crate::pipeio::Pipe;
use crate::testkit::{check, chr, fail, installed, kind, parse_keys, quiet, w, Direct, Need, Snap, DOWN, ENTER, ESC, ONE_AT_A_TIME, PAGE_DOWN, SPACE};
use crate::{engine, server, token};
use shanjie_core::ffi::{self as core_ffi, ShanjieKey, ShanjieOutput};
use shanjie_win_proto::{self as proto, ClientMsg, Key, Out, PollResult, Polled, ServerMsg};
use std::ptr;
use std::sync::{OnceLock, PoisonError};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};

fn server_name() -> &'static [u16] {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        let name = format!(r"\\.\pipe\shanjie-test-host-{}", std::process::id());
        check(server::start(&name, 8, token::process_facts().need("own token")), "the test server starts");
        // The shared server runs the engine of `testkit::installed`: the current rules (key scheme 0) and the rerank on.
        installed();
        name.encode_utf16().chain([0]).collect()
    })
}

fn deadline() -> Option<Instant> {
    Some(Instant::now() + Duration::from_secs(10))
}

struct Client {
    pipe: Pipe,
    seq: u64,
}

impl Client {
    /// Connects and says `Hello` with an explicit `app_id`; returns the host's answer.
    fn hello_with_app(app_id: &str) -> (Client, ServerMsg) {
        let name = server_name();
        // FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE | READ_CONTROL, identification only: the text service's flags (client.rs).
        let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        // SAFETY: NUL-terminated name.
        let h = unsafe { CreateFileW(PCWSTR(name.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("the test pipe opens");
        let mut c = Client { pipe: Pipe::new(h).need("event"), seq: 0 };
        let m = c.call(&ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: w(app_id) });
        (c, m)
    }

    /// Connects and says `Hello` as a built-in chat app (`discord.exe`) so pre-W5 chat-baseline tests match `Direct::new()`.
    fn hello() -> (Client, ServerMsg) {
        Client::hello_with_app("discord.exe")
    }

    /// A connection that got `Welcome` with explicit `app_id`.
    fn welcomed_as(app_id: &str) -> Client {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::hello_with_app(app_id) {
                (c, ServerMsg::Welcome { .. }) => return c,
                (_, ServerMsg::Refuse { reason: proto::REFUSE_LIMIT }) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                _ => fail("the host did not welcome the client"),
            }
        }
    }

    /// A connection that got `Welcome`. Slots of connections just closed are given back when the host sees the close, so a
    /// `Refuse { 2 }` is retried for a moment.
    fn welcomed() -> Client {
        Client::welcomed_as("discord.exe")
    }

    fn send(&mut self, m: &ClientMsg) -> u64 {
        self.seq += 1;
        self.pipe.write_all(&proto::encode_client(self.seq, m).need("encode"), deadline()).need("write");
        self.seq
    }

    fn call(&mut self, m: &ClientMsg) -> ServerMsg {
        self.call_raw(m).1
    }

    /// The answer and its bytes as they came off the pipe.
    fn call_raw(&mut self, m: &ClientMsg) -> (Vec<u8>, ServerMsg) {
        let seq = self.send(m);
        let f = self.pipe.read_frame(deadline()).need("an answer");
        let (s, m) = proto::decode_server(&f).need("a well-formed answer");
        check(s == seq, "the answer carries the seq of the request");
        (f, m)
    }

    fn poll(&mut self, ctx: u64, snap: u64) -> (Vec<u8>, Polled) {
        match self.call_raw(&ClientMsg::Poll { ctx, snap }) {
            (f, ServerMsg::Polled(p)) => (f, p),
            _ => fail("the host did not answer the poll with a Polled"),
        }
    }

    fn key(&mut self, ctx: u64, ch: char) -> Out {
        self.keyk(ctx, chr(ch))
    }

    fn keyk(&mut self, ctx: u64, key: Key) -> Out {
        match self.call(&ClientMsg::Key { ctx, key, allow_learning: false, left_context: vec![] }) {
            ServerMsg::Out(o) => {
                check(o.ran && !o.core_error && proto::out_ok(&o), "a usable Out");
                o
            }
            _ => fail("the host did not answer the key with an Out"),
        }
    }
}

#[test]
fn another_connection_cannot_reach_a_composition_through_its_ctx() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut a = Client::welcomed();
    let mut b = Client::welcomed();
    let ctx = 7;
    a.key(ctx, 's');
    let o = a.key(ctx, 'u');
    check(o.preedit == w("ㄋㄧ"), "A composes ㄋㄧ");
    // B's Release and Reset name A's ctx but are B's: A's composition is untouched.
    b.send(&ClientMsg::Release { ctx });
    b.send(&ClientMsg::Reset { ctx });
    // Release and Reset have no answer; give B's connection thread time to act on them before A's next key.
    std::thread::sleep(Duration::from_millis(300));
    let o = a.key(ctx, '3');
    check(!o.took_over, "A still owns the engine after B's Release and Reset");
    check(o.preedit == w("你"), "A's composition went on");
    // B's key with A's ctx is B's own: it takes the engine (A's state is discarded, §5.5 item 8) and sees none of A's text.
    let ob = b.key(ctx, 'c');
    check(ob.took_over && ob.commit.is_empty() && ob.preedit == w("ㄏ"), "B gets only its own key");
    // A sees that it lost the engine.
    check(a.key(ctx, 'l').took_over, "A is told the engine changed hands");
}

#[test]
fn a_rate_limited_client_gets_a_usable_connection_next() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut held: Vec<Client> = (0..4).map(|_| Client::welcomed()).collect();
    let (fifth, m) = Client::hello();
    check(m == ServerMsg::Refuse { reason: proto::REFUSE_LIMIT }, "the fifth connection of one client is refused with reason 2");
    drop(fifth);
    drop(held.pop());
    let mut c = Client::welcomed();
    let o = c.key(1, 's');
    check(o.preedit == w("ㄋ"), "the next connection types");
}

// ---- the semantic rerank over the pipe (docs/spec/windows-tip.md §5.3, §5.5 item 8; the engine's side is `rerank_tests`) ----

/// ㄨㄛˇ ㄉㄥˇ ㄧ ㄒㄧㄚˋ ㄗㄞˋ ㄍㄨㄛˋ ㄑㄩˋ, the sentence of `rerank_tests`.
const RERANK_SENTENCE: &str = "j i 3 2 / 3 u space v u 8 4 y 9 4 e j i 4 f m 4";

#[test]
fn the_rerank_comes_back_through_a_poll_and_only_to_its_owner() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();
    let mut a = Client::welcomed();
    let mut b = Client::welcomed();
    let ctx = 11;
    let shown = parse_keys(RERANK_SENTENCE).into_iter().map(|k| a.keyk(ctx, k)).last().need("keys");
    check(shown.pending && shown.preedit == w("我等一下在過去"), "the last key shows the n-gram's text and says a rerank is pending");
    // A asks until the job has run: `running` on the way, then the snapshot.
    let until = Instant::now() + Duration::from_secs(60);
    let (id, snap) = loop {
        match a.poll(ctx, 0).1 {
            Polled { pending: true, what: PollResult::Snapshot { snap, out }, .. } => break (snap, out),
            Polled { pending: true, what: PollResult::Running, .. } if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => fail("A's poll gave neither `running` nor the snapshot"),
        }
    };
    check(proto::snapshot_ok(&snap) && snap.preedit == w("我等一下再過去"), "the snapshot is the reranked composition");
    // B with A's ctx, and A with another ctx: the fixed answer, the same bytes but for the seq, 27 of them (PROTO 5): none of A's text.
    let (fb, pb) = b.poll(ctx, 0);
    let (fa, pa) = a.poll(ctx + 1, id);
    let fixed = Polled { config_gen: engine::config_gen(), pending: false, pred_pending: false, what: PollResult::Idle };
    check(pb == fixed && pa == fixed, "a non-owner gets `idle`, flag 0");
    check(fb.len() == proto::HEADER_LEN + 11 && fa.len() == fb.len() && fb[..8] == fa[..8] && fb[proto::HEADER_LEN..] == fa[proto::HEADER_LEN..], "byte for byte the same but for the seq");
    // A, with its own ctx, still gets the same snapshot, until it hands the number back.
    check(matches!(a.poll(ctx, 0).1, Polled { pending: true, what: PollResult::Snapshot { snap: again, out }, .. } if again == id && out == snap), "the same snapshot again");
    check(a.poll(ctx, id).1 == fixed, "confirmed: idle, flag 0");
    let sent = a.keyk(ctx, kind(ENTER));
    check(sent.commit == w("我等一下再過去") && !sent.pending, "Enter sends the reranked text");
}

/// A client of an older protocol (PROTO 4 or PROTO 5) is told so with `Refuse { 1 }`, and nothing else (WIN-W12 §1.3).
#[test]
fn a_proto_5_hello_is_refused_with_reason_1() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let name = server_name();
    let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
    let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
    for old_proto in [4u16, 5u16] {
        // SAFETY: NUL-terminated name.
        let h = unsafe { CreateFileW(PCWSTR(name.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("the test pipe opens");
        let pipe = Pipe::new(h).need("event");
        let mut hello = proto::encode_client(5, &ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: vec![] }).need("encode");
        hello[4..6].copy_from_slice(&old_proto.to_le_bytes());
        pipe.write_all(&hello, deadline()).need("write");
        let f = pipe.read_frame(deadline()).need("an answer");
        check(proto::decode_server(&f) == Some((5, ServerMsg::Refuse { reason: proto::REFUSE_PROTO })), "Refuse { 1 } with the seq of the Hello");
    }
}

// ---- the candidate window (docs/spec/windows-tip.md §3.15) ----
// `Direct` (testkit) is the core with the rerank off: what the host shows for a key before any rerank is applied is the n-gram's answer, rerank on or off.

/// The host's answer is the core's output: the rows, the selection, first and total, the text and the caret.
fn same(o: &Out, d: &Snap, step: &str) {
    check(o.handled == d.handled && o.commit == d.commit && o.preedit == d.preedit, &format!("{step}: handled, commit and preedit equal the core's"));
    check(o.candidate_selected == d.selected, &format!("{step}: candidate_selected equals the core's"));
    if d.selected >= 0 {
        check(o.candidates == d.candidates && o.candidate_first == d.first && o.candidate_total == d.total, &format!("{step}: rows, first and total equal the core's"));
    } else {
        check(o.candidates.is_empty() && o.candidate_first == 0 && o.candidate_total == 0, &format!("{step}: a closed window carries nothing"));
    }
}

#[test]
fn the_window_the_host_sends_is_the_one_the_core_gives() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut a = Client::welcomed();
    let core = Direct::new();
    let ctx = 5;
    // Compose 你, then Space opens the vertical window.
    for c in ['s', 'u', '3'] {
        same(&a.key(ctx, c), &core.key(chr(c)), "compose");
    }
    let (o, d) = (a.keyk(ctx, kind(SPACE)), core.key(kind(SPACE)));
    same(&o, &d, "Space");
    check(o.candidate_selected == 0 && !o.candidates.is_empty() && o.candidates.len() <= 9 && o.candidate_total as usize >= o.candidates.len(), "Space opens a window at its first row");
    check(d.selected == 0 && d.first == 0, "the core opened it at the first row");
    // Down moves, Page Down (kind 15) turns the page when the list is longer than one page, Esc closes.
    same(&a.keyk(ctx, kind(DOWN)), &core.key(kind(DOWN)), "Down");
    let (o, d) = (a.keyk(ctx, kind(PAGE_DOWN)), core.key(kind(PAGE_DOWN)));
    same(&o, &d, "Page Down");
    let (o, d) = (a.keyk(ctx, kind(ESC)), core.key(kind(ESC)));
    same(&o, &d, "Esc");
    check(o.candidate_selected == -1 && o.candidates.is_empty() && !o.preedit.is_empty(), "Esc closes the window and keeps the composition");
    // The same through the number key: Down opens, 2 picks the second row (the core's output equal at each step).
    let (o, d) = (a.keyk(ctx, kind(DOWN)), core.key(kind(DOWN)));
    same(&o, &d, "Down opens");
    check(o.candidate_selected >= 0, "Down opens the window");
    same(&a.key(ctx, '2'), &core.key(chr('2')), "digit");
}

#[test]
fn a_connection_never_gets_the_candidates_of_a_window_it_does_not_own() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut a = Client::welcomed();
    let mut b = Client::welcomed();
    let ctx = 9;
    for c in ['s', 'u', '3'] {
        a.key(ctx, c);
    }
    let oa = a.keyk(ctx, kind(SPACE));
    check(oa.candidate_selected >= 0 && oa.candidates.len() > 1, "A has a window open");
    let hit = |o: &Out, what: &str| {
        check(o.candidate_selected == -1 && o.candidates.is_empty() && o.candidate_first == 0 && o.candidate_total == 0, &format!("{what}: no window"));
        for c in &oa.candidates {
            check(!o.commit.windows(c.len()).any(|x| x == c.as_slice()) && !o.preedit.windows(c.len()).any(|x| x == c.as_slice()), &format!("{what}: no row of A's window in the text"));
        }
    };
    // B names A's ctx with a Release and a Reset (no effect), then types with it: B takes the engine and sees none of A's rows.
    b.send(&ClientMsg::Release { ctx });
    b.send(&ClientMsg::Reset { ctx });
    std::thread::sleep(Duration::from_millis(300));
    let ob = b.key(ctx, 'c');
    check(ob.took_over, "B took the engine");
    hit(&ob, "B's first key");
    // B's own window holds B's rows, none of A's.
    b.key(ctx, 'l');
    b.key(ctx, '3');
    let obw = b.keyk(ctx, kind(SPACE));
    check(obw.candidate_selected >= 0, "B has a window of its own");
    for c in &obw.candidates {
        check(!oa.candidates.contains(c), "B's window shares no row with A's");
    }
    // A, back on the engine, is told, and gets none of B's rows.
    let oa2 = a.key(ctx, 'x');
    check(oa2.took_over, "A is told the engine changed hands");
    for c in &obw.candidates {
        check(!oa2.candidates.contains(c), "A gets no row of B's window");
    }
}

/// The keys of the VM run and of `replay_keys_vertical`, one token each, separated by spaces: a character is its keycap on the standard
/// layout, `space`, `enter`, `esc`, `down`, `up`, `pgup`, `pgdn`, `bksp` are the other keys. The text: ㄇㄧㄥˊ ㄊㄧㄢ ㄗㄠˇ ㄕㄤˋ (明天早上, from the first row of
/// `eval/dev/user-typing.txt`), Down opens the window, two more Downs, `3` picks the third row, ㄨㄛˇ ㄧㄠˋ, Space opens the window, Enter picks the selected row, Enter sends the
/// composition. It covers opening, Down, a number pick and an Enter pick. The VM driver reads this same line.
const REPLAY_KEYS_VERTICAL: &str = "a u / 6 w u 0 space y l 3 g ; 4 down down down 3 j i 3 u l 4 space enter enter";

/// The text the core sends for `REPLAY_KEYS_VERTICAL`, UTF-16 units as `\uXXXX`. EMPTY until it is filled in: run
/// `cargo test -p shanjie-host print_replay_keys_vertical -- --ignored --nocapture` once (on the machine that has the models) and paste the `const` line it prints over this one (a raw string).
const REPLAY_KEYS_VERTICAL_EXPECTED: &str = r"\u660e\u5929\u65e9\u5c1a\u6211\u8981";

/// Feeds the keys to a fresh engine and returns everything it sent as text; the composition is empty at the end, and a window opened on the way iff `want_window`.
fn replay(line: &str, want_window: bool) -> Vec<u16> {
    replay_on(&Direct::new(), line, want_window)
}

fn replay_on(core: &Direct, line: &str, want_window: bool) -> Vec<u16> {
    let (mut text, mut saw_window) = (Vec::new(), false);
    let mut last = None;
    for k in parse_keys(line) {
        let s = core.key(k);
        text.extend_from_slice(&s.commit);
        saw_window |= s.selected >= 0;
        last = Some(s);
    }
    check(saw_window == want_window, "a candidate window opened during the replay exactly when expected");
    check(last.is_some_and(|l| l.preedit.is_empty() && l.selected == -1), "the replay ends with nothing composed and no window");
    text
}

fn escape(u: &[u16]) -> String {
    u.iter().map(|x| format!("\\u{x:04x}")).collect()
}

fn unescape(s: &str) -> Vec<u16> {
    s.split("\\u").skip(1).map(|h| u16::from_str_radix(h, 16).need("hex digits")).collect()
}

#[test]
fn replay_keys_vertical() {
    check(!REPLAY_KEYS_VERTICAL_EXPECTED.is_empty(), "REPLAY_KEYS_VERTICAL_EXPECTED is not filled in: run print_replay_keys_vertical --ignored --nocapture and paste its line");
    check(replay(REPLAY_KEYS_VERTICAL, true) == unescape(REPLAY_KEYS_VERTICAL_EXPECTED), "the replay sends the expected text");
}

/// Prints the one line `replay_keys_vertical` expects. The sentence is public (a row of eval/dev/user-typing.txt), so this is the one test that prints.
#[test]
#[ignore = "run by hand: prints the expected text of replay_keys_vertical"]
fn print_replay_keys_vertical() {
    println!("const REPLAY_KEYS_VERTICAL_EXPECTED: &str = r\"{}\";", escape(&replay(REPLAY_KEYS_VERTICAL, true)));
}

/// The first sitting of the warm-up measurement (docs/spec/windows-tip.md §5.2): ㄨㄛˇ ㄇㄣˊ ㄑㄩˋ ㄔ ㄈㄢˋ, no syllable in common with the warm-up's, sent with Enter and no window.
const FIRST_KEYS: &str = "j i 3 a p 6 f m 4 t space z 0 4 enter";
/// The text the core sends for `FIRST_KEYS`, UTF-16 units as `\uXXXX`.
const FIRST_KEYS_EXPECTED: &str = r"\u6211\u5011\u53bb\u5403\u98ef";

#[test]
fn replay_first_keys() {
    check(replay(FIRST_KEYS, false) == unescape(FIRST_KEYS_EXPECTED), "the replay sends the expected text");
}

/// After `engine::warm_with` the engine holds nothing (no composition, no window, nothing to commit), and the next replay sends what a cold engine sends.
#[test]
fn warm_up_leaves_no_trace() {
    let core = Direct::new();
    // SAFETY: a live engine of this test, used on this thread only.
    check(unsafe { engine::warm_with(core.0, &engine::WARM_KEYS) }, "the warm-up resets");
    let o = core.key(kind(ENTER));
    check(o.commit.is_empty() && o.preedit.is_empty() && o.selected == -1, "nothing is composed or committed after the warm-up");
    check(replay_on(&core, REPLAY_KEYS_VERTICAL, true) == unescape(REPLAY_KEYS_VERTICAL_EXPECTED), "the replay after the warm-up sends the expected text");
    check(replay_on(&core, FIRST_KEYS, false) == unescape(FIRST_KEYS_EXPECTED), "the first keys after the warm-up send the expected text");
}

/// A key the core refuses in the middle of the warm-up (a lone surrogate is not a Unicode scalar: return code 2) stops it with a composition pending; the reset still empties the engine.
#[test]
fn warm_up_failing_midway_still_resets() {
    let core = Direct::new();
    let bad = Key { kind: 1, ch: 0xD800, modifiers: 0 };
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: a live engine; the output, if any, is freed at once.
    let rc = unsafe {
        let rc = core_ffi::shanjie_engine_key(core.0, ShanjieKey { kind: bad.kind, ch: bad.ch, modifiers: bad.modifiers }, &mut o);
        if !o.is_null() {
            core_ffi::shanjie_output_free(o);
        }
        rc
    };
    check(rc != 0, "the core refuses the injected key");
    // SAFETY: as above.
    check(unsafe { engine::warm_with(core.0, &[chr('a'), chr('u'), bad, chr('6')]) }, "the reset after the failed warm-up works");
    let o = core.key(kind(ENTER));
    check(o.commit.is_empty() && o.preedit.is_empty() && o.selected == -1, "nothing is composed or committed after the failed warm-up");
}

/// The virtual keys of the text service's mapping table, the digits, letters and punctuation keys, the page keys, and the unmapped ones.
fn all_vks() -> Vec<u32> {
    let mut vks: Vec<u32> = vec![0x20, 0x0D, 0x08, 0x2E, 0x1B, 0x25, 0x27, 0x26, 0x28, 0x24, 0x23, 0x09, 0x21, 0x22, 0x70, 0x60, 0x10, 0x11, 0x12, 0xE5];
    vks.extend(0x30..=0x39);
    vks.extend(0x41..=0x5A);
    vks.extend([0xBA, 0xBF, 0xC0, 0xDB, 0xDC, 0xDD, 0xDE, 0xBB, 0xBD, 0xBC, 0xBE]);
    vks
}

/// An unfinished syllable ㄋ.
fn open_syllable(core: &Direct) {
    core.reset();
    core.key(chr('s'));
}

/// The composition ㄋㄧˇ (你).
fn open_composition(core: &Direct) {
    core.reset();
    for c in ['s', 'u', '3'] {
        core.key(chr(c));
    }
}

/// Opens the window of ㄋㄧˇ: Down opens it in both schemes (in scheme 1 Space types a space unit).
fn open_window(core: &Direct) {
    core.reset();
    for c in ['s', 'u', '3'] {
        core.key(chr(c));
    }
    let o = core.key(kind(DOWN));
    check(o.selected >= 0 && !o.candidates.is_empty(), "the window opens");
}

/// The composition ㄋㄧˇ (你) on ETen layout.
fn open_composition_eten(core: &Direct) {
    core.reset();
    for c in ['n', 'e', '3'] {
        core.key(chr(c));
    }
}

/// An unfinished syllable ㄋ on ETen layout.
fn open_syllable_eten(core: &Direct) {
    core.reset();
    core.key(chr('n'));
}

/// Opens the window of ㄋㄧˇ on ETen layout.
fn open_window_eten(core: &Direct) {
    core.reset();
    for c in ['n', 'e', '3'] {
        core.key(chr(c));
    }
    let o = core.key(kind(DOWN));
    check(o.selected >= 0 && !o.candidates.is_empty(), "the ETen window opens");
}

/// docs/spec/windows-tip.md §3.6: the text service's key predicate against the real core, with a candidate window open, in both key schemes and both layouts. Every virtual key of the mapping
/// table, the digits, letters and punctuation keys, the page keys, and the unmapped ones, with every Shift, Ctrl and Caps Lock combination
/// (Alt and Win keys are never sent): whenever the core handles the key, `OnTestKeyDown` must say it may be eaten, and the page keys map only with no modifier.
#[test]
fn window_keys_match_the_core() {
    use crate::keys::{map_key, may_eat, Mods};
    use shanjie_win_proto::settings::Settings;
    let vks = all_vks();
    for layout in [0u8, 1] {
        for scheme in [0u8, 1] {
            let mut s = Settings::default();
            s.key_scheme = scheme;
            s.layout = layout;
            let core = Direct::with_settings(&s);
            let cfg = s.to_client_config(1, 0, shanjie_win_proto::LEARNING_STATUS_UNAVAILABLE);
            let prep = if layout == 0 { open_window } else { open_window_eten };
            let (mut combos, mut handled_n) = (0u32, 0u32);
            for &vk in &vks {
                for bits in 0..8u32 {
                    let mods = Mods { shift: bits & 1 != 0, ctrl: bits & 2 != 0, caps: bits & 4 != 0, ..Mods::default() };
                    let page = vk == 0x21 || vk == 0x22;
                    let k = map_key(vk, mods, true);
                    if page {
                        check(k.is_some() == (bits == 0), &format!("vk {vk:#x} mods {bits}: a page key maps only with no modifier"));
                        check(map_key(vk, mods, false).is_none(), &format!("vk {vk:#x} mods {bits}: a page key never maps without a window"));
                    }
                    let Some(k) = k else { continue };
                    prep(&core);
                    let snap = core.key(k);
                    combos += 1;
                    if snap.handled {
                        handled_n += 1;
                        check(may_eat(&cfg, false, true, k), &format!("layout {layout} scheme {scheme} vk {vk:#x} mods {bits}: the core handles it, OnTestKeyDown must say TRUE"));
                    }
                    if page {
                        check(snap.handled, &format!("vk {vk:#x}: the core handles a page key with a window open"));
                    }
                }
            }
            // The keys of rules 3v-8 are handled and may be eaten.
            for c in '1'..='9' {
                prep(&core);
                check(core.key(chr(c)).handled && may_eat(&cfg, false, true, chr(c)), "a digit");
            }
            for k in [SPACE, ENTER, ESC, 4, DOWN, 9, 7, 8, 14, 15] {
                prep(&core);
                check(core.key(kind(k)).handled && may_eat(&cfg, false, true, kind(k)), "a window key");
            }
            println!("layout {layout} scheme {scheme}: {combos} combinations with a window open, {handled_n} handled by the core, 0 where the core handles a key OnTestKeyDown refuses");
        }
    }
}

/// docs/spec/windows-tip.md §3.6, WIN-W3, WIN-W7 §1.2 / §3.1: `may_eat(&cfg, composing, window, key)` against the real core across:
/// 1) the W7 matrix `(scheme ∈ {0, 1}) × (layout ∈ {0, 1}) × (punct_layout ∈ {0, 1}) × (half_punct_mask ∈ {0, 0x006099FF, 0x07FFFFFF})`, and
/// 2) the W3 matrix `(scheme ∈ {0, 1}) × (layout ∈ {0, 1}) × (english ∈ {false, true}) × (abbreviation ∈ {false, true})`.
/// With an empty composition both ways: 0 misses and 0 false eats (explicitly verifying ETen S0 `5`/`6` -> `false`).
/// With an unfinished syllable, a composition or a window open: 0 misses.
#[test]
fn may_eat_matches_the_core_in_both_schemes() {
    use crate::keys::{map_key, may_eat, may_eat_either, passthrough_ascii, Mods};
    use shanjie_win_proto::settings::{Settings, HALF_PUNCT_ALL_MASK, HALF_PUNCT_DEFAULT_MASK};
    let vks = all_vks();
    let mut configs = Vec::new();
    for scheme in [0u8, 1] {
        for layout in [0u8, 1] {
            for punct_layout in [0u8, 1] {
                for hp_mask in [0u32, HALF_PUNCT_DEFAULT_MASK, HALF_PUNCT_ALL_MASK] {
                    let mut s = Settings::default();
                    s.key_scheme = scheme;
                    s.layout = layout;
                    s.punct_layout = punct_layout;
                    s.half_punct = hp_mask != 0;
                    s.half_punct_mask = hp_mask;
                    configs.push(s);
                }
            }
            for english in [false, true] {
                for abbreviation in [false, true] {
                    let mut s = Settings::default();
                    s.key_scheme = scheme;
                    s.layout = layout;
                    s.english = english;
                    s.abbreviation = abbreviation;
                    configs.push(s);
                }
            }
        }
    }
    for s in configs {
        let core = Direct::with_settings(&s);
        let cfg = s.to_client_config(1, 0, shanjie_win_proto::LEARNING_STATUS_UNAVAILABLE);
        if s.layout == 1 {
            check(!may_eat(&cfg, false, false, chr('5')) && !may_eat(&cfg, false, false, chr('6')), "ETen S0 5 and 6 must return false");
        }
        let states: [(&str, fn(&Direct), bool, bool); 4] = if s.layout == 0 {
            [("empty", Direct::reset, false, false), ("syllable", open_syllable, true, false), ("composition", open_composition, true, false), ("window", open_window, true, true)]
        } else {
            [
                ("empty", Direct::reset, false, false),
                ("syllable", open_syllable_eten, true, false),
                ("composition", open_composition_eten, true, false),
                ("window", open_window_eten, true, true),
            ]
        };
        let (mut combos, mut eaten, mut taken) = (0u32, 0u32, 0u32);
        for (name, prepare, composing, window) in states {
            for &vk in &vks {
                for bits in 0..8u32 {
                    let mods = Mods { shift: bits & 1 != 0, ctrl: bits & 2 != 0, caps: bits & 4 != 0, ..Mods::default() };
                    let Some(k) = map_key(vk, mods, window) else { continue };
                    prepare(&core);
                    let snap = core.key(k);
                    let core_takes = snap.handled || !snap.commit.is_empty();
                    let eat = may_eat(&cfg, composing, window, k);
                    combos += 1;
                    eaten += u32::from(eat);
                    taken += u32::from(core_takes);
                    let what = format!(
                        "scheme {}, layout {}, punct {}, hp {:#x}, en={}, abbr={}, {name}, vk {vk:#x}, mods {bits}",
                        s.key_scheme, s.layout, s.punct_layout, cfg.half_punct_mask, s.english, s.abbreviation
                    );
                    check(!core_takes || eat, &format!("{what}: the core takes the key, OnTestKeyDown must say TRUE"));
                    if mods.caps {
                        check(!eat && !core_takes, &format!("{what}: Rule 1 CapsLock must never be claimed in OnTestKeyDown or taken by the core"));
                    }
                    if !composing && !window {
                        check(!eat || core_takes, &format!("{what}: OnTestKeyDown says TRUE, the core passes the key on (an IMM32 host would lose it)"));
                        check(may_eat_either(k) || !eat, &format!("{what}: may_eat_either is TRUE whenever any config eats"));
                    } else if eat && !snap.handled && snap.preedit.is_empty() && snap.selected < 0 && !mods.ctrl && !mods.alt && !mods.win {
                        let is_printable_vk = (0x41..=0x5A).contains(&vk)
                            || (0x30..=0x39).contains(&vk)
                            || matches!(vk, 0x20 | 0xBA | 0xBF | 0xC0 | 0xDB | 0xDC | 0xDD | 0xDE | 0xBB | 0xBD | 0xBC | 0xBE);
                        if is_printable_vk {
                            check(
                                passthrough_ascii(vk, mods).is_some(),
                                &format!("{what}: Rule 21 printable ASCII passthrough must be mapped by keys::passthrough_ascii"),
                            );
                        }
                    }
                }
            }
        }
        println!(
            "scheme {} layout {} punct {} hp {:#x} en={} abbr={}: {combos} combos, {eaten} eaten, {taken} taken, 0 disagreements",
            s.key_scheme, s.layout, s.punct_layout, cfg.half_punct_mask, s.english, s.abbreviation
        );
    }
}

// ---- key scheme 1 (docs/spec/keys-and-composition.md §4.1.1, docs/spec/windows-tip.md §3.4, §5.2, §5.3) ----

/// The segments of the VM runs, one per row of the scheme 1 rules and the cells run in the Run dialog, one token each separated by spaces (the tokens of `parse_keys`; `S+` and `C+` are Shift and
/// Control). Every segment starts from an empty composition. `REPLAY_KEYS_MS` (scheme 1, expectations) and `print_vm_keys_scheme0` (scheme 0, the expected values of the switch-back run)
/// both read this table, and the VM driver copies its key strings from it: a string is defined here once. The last three are the cells of the Run dialog, whose
/// composition cannot be read back (the strings stop before the Enter that would run the text).
const VM_KEY_STRINGS: &[(&str, &str)] = &[
    ("enter-on-syllable", "s enter"),
    ("shift-enter-on-syllable", "s S+enter"),
    ("space-on-syllable", "s space"),
    ("shift-a-on-syllable", "s S+a"),
    ("shift-a-after-unit", "s u 3 s S+a"),
    ("shift-comma-on-syllable", "s S+,"),
    ("shift-period-on-syllable", "s S+."),
    ("shift-comma-after-unit", "s u 3 s S+,"),
    ("shift-comma-in-composition", "s u 3 S+,"),
    ("shift-period-in-composition", "s u 3 S+."),
    ("shift-comma-empty", "S+,"),
    ("shift-period-empty", "S+."),
    ("space-in-composition", "s u 3 space j i 3 down"),
    ("tab-in-composition", "s u 3 tab"),
    ("shift-tab-in-composition", "s u 3 S+tab"),
    ("shift-a-in-composition", "s u 3 S+a j i 3 bksp"),
    ("shift-a-in-composition-backspaces", "s u 3 S+a j i 3 bksp bksp"),
    ("tone-3", "s u 3 3"),
    ("tone-4", "s u 3 4"),
    ("tone-6", "s u 3 6"),
    ("tone-7", "s u 3 7"),
    ("up-in-composition", "s u 3 up"),
    ("up-twice-in-composition", "s u 3 up up"),
    ("up-three-times-in-composition", "s u 3 up up up"),
    ("up-then-down-in-composition", "s u 3 up down"),
    ("down-esc-then-up-in-composition", "s u 3 down esc up"),
    ("up-twice-then-enter", "s u 3 up up enter"),
    ("up-on-wo3", "j i 3 up"),
    ("up-twice-on-wo3", "j i 3 up up"),
    ("up-three-times-on-wo3", "j i 3 up up up"),
    ("up-on-qu4", "f m 4 up"),
    ("up-twice-on-qu4", "f m 4 up up"),
    ("up-three-times-on-qu4", "f m 4 up up up"),
    ("up-on-ni3-wo3", "s u 3 j i 3 up"),
    ("up-twice-on-ni3-wo3", "s u 3 j i 3 up up"),
    ("up-three-times-on-ni3-wo3", "s u 3 j i 3 up up up"),
    ("up-on-wo3-men2", "j i 3 a p 6 up"),
    ("up-twice-on-wo3-men2", "j i 3 a p 6 up up"),
    ("up-three-times-on-wo3-men2", "j i 3 a p 6 up up up"),
    ("down-on-wo3-men2", "j i 3 a p 6 down"),
    ("shift-enter-in-composition", "s u 3 S+enter"),
    ("ctrl-comma-empty", "C+,"),
    ("ctrl-period-empty", "C+."),
    ("ctrl-comma-on-syllable", "s C+,"),
    ("ctrl-period-in-composition", "s u 3 C+."),
    ("ctrl-comma-in-window", "s u 3 down C+,"),
    ("backspace-in-window", "s u 3 down bksp"),
    ("up-in-window-at-first-row", "s u 3 down up"),
    ("up-in-window-across-a-page", "s u 3 down pgdn up"),
    ("space-in-window-keeps-no-position", "s u 3 down down space"),
    ("page-down-in-window-twice", "s u 3 down pgdn pgdn"),
    ("page-down-in-window-after-the-last-page", "s u 3 down end pgdn"),
    ("space-in-window-after-the-last-page", "s u 3 down end space"),
    ("page-up-in-window-at-first-page", "s u 3 down pgup"),
    ("down-in-window-across-a-page", "s u 3 down down down down down down down down down down"),
    ("down-in-window-at-the-last-row", "s u 3 down end down"),
    ("tab-in-window", "s u 3 down tab"),
    ("shift-tab-in-window", "s u 3 down S+tab"),
    ("right-in-window", "s u 3 down right"),
    ("left-in-window", "s u 3 down down left"),
    ("home-in-window", "s u 3 down home"),
    ("delete-in-window", "s u 3 down del"),
    ("end-in-window", "s u 3 down end"),
    ("shift-enter-in-window", "s u 3 down down S+enter"),
    ("zhuyin-a-in-window", "s u 3 down a"),
    ("zhuyin-semicolon-in-window", "s u 3 down ;"),
    ("zhuyin-zero-in-window", "s u 3 down 0"),
    ("zhuyin-minus-in-window", "s u 3 down -"),
    ("shift-a-in-window", "s u 3 down S+a"),
    ("shift-comma-in-window", "s u 3 down S+,"),
    ("shift-period-in-window", "s u 3 down S+."),
    // The cells of the Run dialog (docs/windows/ms-zhuyin-ref.md): the same strings as above, named for the dialog.
    ("run-dialog-space-then-zhuyin", "s u 3 space j i 3 down"),
    ("run-dialog-shift-a-after-unit", "s u 3 s S+a"),
    ("run-dialog-shift-comma-after-unit", "s u 3 s S+,"),
];

/// What a segment of `REPLAY_KEYS_MS` ends with.
enum Want {
    /// Everything the segment committed, the last composition, whether the last key was handled, and whether a window is open at the end. A text is that of Microsoft Zhuyin's measurement
    /// (docs/windows/ms-zhuyin-ref.md), except where the scheme 1 rules differ on purpose: Shift+Enter in a composition (sent and handled), and the characters
    /// of the K18 Up swaps, which come from this lexicon's lists (the positions are Microsoft Zhuyin's).
    Text { commit: &'static str, preedit: &'static str, handled: bool, window: bool },
    /// A rule about the window, judged on the outputs just before and after the last key: no character is written down, the window's own total says where the rule points.
    Window(fn(&Snap, &Snap) -> bool),
}

use Want::{Text, Window};

/// First row of the last page of a list of `total`.
fn last_first(total: u32) -> u32 {
    (total.max(1) - 1) / 9 * 9
}
/// K18 (rules 16u, 15d): the window has just opened (none before the key), on the first row of the first page, and its first item is the text the composition
/// shows over that item's span (the composition ends with it; the cursor is at the end in these segments).
fn opens_with_the_shown_text_first(before: &Snap, after: &Snap) -> bool {
    before.selected < 0 && after.selected == 0 && after.first == 0 && after.candidates.first().is_some_and(|c| !c.is_empty() && after.preedit.ends_with(c))
}
/// The window, with a second page at least, is untouched by the key: the outputs equal.
fn window_stays(before: &Snap, after: &Snap) -> bool {
    before.selected == 0 && before.total > 9 && after == before
}
/// From the first row of a list of three pages or more: the last row of the last page.
fn jumps_to_the_last_row(before: &Snap, after: &Snap) -> bool {
    before.selected == 0 && before.first == 0 && before.total > 18 && after.first == last_first(before.total) && after.first + after.selected as u32 == before.total - 1
}
/// From the second page: the row before it, on the first page, still a whole page from 0.
fn up_to_the_previous_page(before: &Snap, after: &Snap) -> bool {
    before.first == 9 && before.selected == 0 && after.first == 0 && after.selected == 8
}
/// From the second row of the first page: the first row of the next page, the position inside the page is not kept.
fn next_page_first_row(before: &Snap, after: &Snap) -> bool {
    before.first == 0 && before.selected == 1 && before.total > 9 && after.first == 9 && after.selected == 0
}
/// From the last page: the first row of the first page.
fn wraps_to_the_first_page(before: &Snap, after: &Snap) -> bool {
    before.first == last_first(before.total) && before.first > 0 && after.first == 0 && after.selected == 0
}
/// From the first page: the first row of the last page.
fn page_up_wraps_to_the_last_page(before: &Snap, after: &Snap) -> bool {
    before.first == 0 && before.total > 9 && after.first == last_first(before.total) && after.selected == 0
}
/// From the second page, a list of three pages or more: the first row of the third page (scheme 0 clamps the last move to the last nine rows).
fn page_down_to_the_third_page(before: &Snap, after: &Snap) -> bool {
    before.first == 9 && before.selected == 0 && before.total > 18 && after.first == 18 && after.selected == 0
}
/// The ninth row, then Down: the first row of the next page.
fn down_across_the_page(before: &Snap, after: &Snap) -> bool {
    before.first == 0 && before.selected == 8 && before.total > 9 && after.first == 9 && after.selected == 0
}
/// The very last row, then Down: back to the first row of the first page.
fn down_at_the_last_row(before: &Snap, after: &Snap) -> bool {
    before.first == last_first(before.total) && before.first + before.selected as u32 == before.total - 1 && after.first == 0 && after.selected == 0
}
/// The window, on its second row, is untouched by the key (scheme 0 moves the selection to the first row for Left).
fn window_stays_on_the_second_row(before: &Snap, after: &Snap) -> bool {
    before.selected == 1 && before.first == 0 && before.total > 9 && after == before
}
/// WIN-W8: Tab / Shift+Tab / Right in a scheme-1 vertical window with > 9 items expands to 3×9 columns.
fn expands_to_three_columns(before: &Snap, after: &Snap) -> bool {
    before.selected == 0
        && before.columns == 0
        && before.total > 9
        && after.columns == 3
        && after.first == 0
        && after.selected == 0
        && after.candidates.len() == (before.total as usize).min(27)
        && after.preedit == before.preedit
}
/// From the first row: the last row of the last page.
fn end_goes_to_the_last_row(before: &Snap, after: &Snap) -> bool {
    before.selected == 0 && before.total > 9 && after.first == last_first(before.total) && after.first + after.selected as u32 == before.total - 1
}

/// Scheme 1's expectations, one per segment of `VM_KEY_STRINGS` (not the Run dialog's three, which repeat strings above), by name. The two cells a Microsoft Zhuyin measurement and the scheme 1 rules
/// part on are named in `Want::Text`. Each row of the scheme 1 rules (`m` rows of docs/spec/keys-and-composition.md §4.1.1) is touched by at least one segment; the 128-unit limit is
/// `core/tests/engine_scheme.rs`'s.
const REPLAY_KEYS_MS: &[(&str, Want)] = &[
    ("enter-on-syllable", Text { commit: "", preedit: "ㄋ", handled: true, window: false }),
    ("shift-enter-on-syllable", Text { commit: "", preedit: "ㄋ", handled: true, window: false }),
    ("space-on-syllable", Text { commit: "", preedit: "ㄋ", handled: true, window: false }),
    ("shift-a-on-syllable", Text { commit: "A", preedit: "", handled: true, window: false }),
    ("shift-a-after-unit", Text { commit: "", preedit: "你A", handled: true, window: false }),
    ("shift-comma-on-syllable", Text { commit: "<", preedit: "", handled: true, window: false }),
    ("shift-period-on-syllable", Text { commit: ">", preedit: "", handled: true, window: false }),
    ("shift-comma-after-unit", Text { commit: "", preedit: "你<", handled: true, window: false }),
    ("shift-comma-in-composition", Text { commit: "", preedit: "你<", handled: true, window: false }),
    ("shift-period-in-composition", Text { commit: "", preedit: "你>", handled: true, window: false }),
    ("shift-comma-empty", Text { commit: "", preedit: "", handled: false, window: false }),
    ("shift-period-empty", Text { commit: "", preedit: "", handled: false, window: false }),
    ("space-in-composition", Text { commit: "", preedit: "你 我", handled: true, window: true }),
    ("tab-in-composition", Text { commit: "", preedit: "你", handled: true, window: false }),
    ("shift-tab-in-composition", Text { commit: "", preedit: "你", handled: true, window: false }),
    ("shift-a-in-composition", Text { commit: "", preedit: "你A", handled: true, window: false }),
    ("shift-a-in-composition-backspaces", Text { commit: "", preedit: "你", handled: true, window: false }),
    ("tone-3", Text { commit: "", preedit: "你ˇ", handled: true, window: false }),
    ("tone-4", Text { commit: "", preedit: "你ˋ", handled: true, window: false }),
    ("tone-6", Text { commit: "", preedit: "你ˊ", handled: true, window: false }),
    ("tone-7", Text { commit: "", preedit: "你˙", handled: true, window: false }),
    // K18 (rules 16u, 15d): the swaps are the 3rd and the 2nd item of [shown, the syllable's singles], the 3rd press and Down open with the shown text first.
    // The characters are this lexicon's (ㄨㄛˇ lists 䂺 before 婐 and 捰, so its swaps differ from Microsoft Zhuyin's 捰, 婐; the positions are the same).
    ("up-in-composition", Text { commit: "", preedit: "擬", handled: true, window: false }),
    ("up-twice-in-composition", Text { commit: "", preedit: "妳", handled: true, window: false }),
    ("up-three-times-in-composition", Window(opens_with_the_shown_text_first)),
    ("up-then-down-in-composition", Window(opens_with_the_shown_text_first)),
    ("down-esc-then-up-in-composition", Text { commit: "", preedit: "擬", handled: true, window: false }),
    ("up-twice-then-enter", Text { commit: "妳", preedit: "", handled: true, window: false }),
    ("up-on-wo3", Text { commit: "", preedit: "婐", handled: true, window: false }),
    ("up-twice-on-wo3", Text { commit: "", preedit: "䂺", handled: true, window: false }),
    ("up-three-times-on-wo3", Window(opens_with_the_shown_text_first)),
    ("up-on-qu4", Text { commit: "", preedit: "覷", handled: true, window: false }),
    ("up-twice-on-qu4", Text { commit: "", preedit: "趣", handled: true, window: false }),
    ("up-three-times-on-qu4", Window(opens_with_the_shown_text_first)),
    ("up-on-ni3-wo3", Text { commit: "", preedit: "你婐", handled: true, window: false }),
    ("up-twice-on-ni3-wo3", Text { commit: "", preedit: "你䂺", handled: true, window: false }),
    ("up-three-times-on-ni3-wo3", Window(opens_with_the_shown_text_first)),
    ("up-on-wo3-men2", Text { commit: "", preedit: "我捫", handled: true, window: false }),
    ("up-twice-on-wo3-men2", Text { commit: "", preedit: "我門", handled: true, window: false }),
    ("up-three-times-on-wo3-men2", Window(opens_with_the_shown_text_first)),
    ("down-on-wo3-men2", Window(opens_with_the_shown_text_first)),
    ("shift-enter-in-composition", Text { commit: "你", preedit: "", handled: true, window: false }),
    ("ctrl-comma-empty", Text { commit: "", preedit: "，", handled: true, window: false }),
    ("ctrl-period-empty", Text { commit: "", preedit: "。", handled: true, window: false }),
    ("ctrl-comma-on-syllable", Text { commit: "", preedit: "，", handled: true, window: false }),
    ("ctrl-period-in-composition", Text { commit: "", preedit: "你。", handled: true, window: false }),
    ("ctrl-comma-in-window", Text { commit: "", preedit: "你，", handled: true, window: false }),
    ("backspace-in-window", Window(window_stays)),
    ("up-in-window-at-first-row", Window(jumps_to_the_last_row)),
    ("up-in-window-across-a-page", Window(up_to_the_previous_page)),
    ("space-in-window-keeps-no-position", Window(next_page_first_row)),
    ("page-down-in-window-twice", Window(page_down_to_the_third_page)),
    ("page-down-in-window-after-the-last-page", Window(wraps_to_the_first_page)),
    ("space-in-window-after-the-last-page", Window(wraps_to_the_first_page)),
    ("page-up-in-window-at-first-page", Window(page_up_wraps_to_the_last_page)),
    ("down-in-window-across-a-page", Window(down_across_the_page)),
    ("down-in-window-at-the-last-row", Window(down_at_the_last_row)),
    ("tab-in-window", Window(expands_to_three_columns)),
    ("shift-tab-in-window", Window(expands_to_three_columns)),
    ("right-in-window", Window(expands_to_three_columns)),
    ("left-in-window", Window(window_stays_on_the_second_row)),
    ("home-in-window", Window(window_stays)),
    ("delete-in-window", Window(window_stays)),
    ("end-in-window", Window(end_goes_to_the_last_row)),
    ("shift-enter-in-window", Text { commit: "", preedit: "你", handled: true, window: false }),
    ("zhuyin-a-in-window", Window(window_stays)),
    ("zhuyin-semicolon-in-window", Window(window_stays)),
    ("zhuyin-zero-in-window", Window(window_stays)),
    ("zhuyin-minus-in-window", Window(window_stays)),
    ("shift-a-in-window", Window(window_stays)),
    ("shift-comma-in-window", Window(window_stays)),
    ("shift-period-in-window", Window(window_stays)),
];

fn keys_of(name: &str) -> &'static str {
    VM_KEY_STRINGS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k).need("a segment of VM_KEY_STRINGS")
}

/// What the wire would carry for a core output: the same fields the host copies (`engine::send`), so `proto::out_ok` can judge it.
fn out_of(s: &Snap) -> Out {
    let open = s.selected >= 0;
    Out {
        config_gen: 0,
        ran: true,
        core_error: false,
        took_over: false,
        handled: s.handled,
        pending: false,
        pred_pending: false,
        commit: s.commit.clone(),
        preedit: s.preedit.clone(),
        cursor_utf16: s.cursor,
        candidate_selected: s.selected,
        candidate_first: if open { s.first } else { 0 },
        candidate_total: if open { s.total } else { 0 },
        candidate_vertical: if open { s.vertical } else { 0 },
        candidate_columns: if open { s.columns } else { 0 },
        english_run_utf16_start: s.english_run_utf16_start,
        english_run_utf16_len: s.english_run_utf16_len,
        active_span_utf16_start: s.active_span_start,
        active_span_utf16_len: s.active_span_len,
        candidates: if open { s.candidates.clone() } else { Vec::new() },
    }
}

/// One segment on a fresh state of `core`: (everything committed, the output before the last key, the output of the last key); every output is judged by `proto::out_ok`.
fn run_segment(core: &Direct, keys: &str) -> (Vec<u16>, Snap, Snap) {
    core.reset();
    let (mut commit, mut before, mut last) = (Vec::new(), None, None);
    for k in parse_keys(keys) {
        let s = core.key(k);
        check(proto::out_ok(&out_of(&s)), "the output of a key passes the client's check");
        commit.extend_from_slice(&s.commit);
        before = last.take();
        last = Some(s);
    }
    let last = last.need("a segment has a key");
    (commit, before.unwrap_or_else(|| last.clone()), last)
}

/// docs/spec/keys-and-composition.md §4.1.1 on the host's own engine with key scheme 1: every segment of `REPLAY_KEYS_MS` ends as its expectation says, and every output passes `proto::out_ok`.
#[test]
fn replay_keys_ms() {
    // `REPLAY_KEYS_MS` validates the pre-W2/pre-English Microsoft Zhuyin baseline (matching
    // `Direct::with_scheme(1)` with `prediction = false`, plus `english = false` so standalone
    // 3/4/6/7 append tone marks rather than starting an English/digit run).
    let mut s = shanjie_win_proto::settings::Settings::default();
    s.key_scheme = 1;
    s.rerank = false;
    s.prediction = false;
    s.english = false;
    let core = Direct::with_settings(&s);
    for (name, want) in REPLAY_KEYS_MS {
        let (commit, before, last) = run_segment(&core, keys_of(name));
        match want {
            Text { commit: c, preedit: p, handled, window } => {
                check(commit == w(c), &format!("{name}: what was committed"));
                check(last.preedit == w(p), &format!("{name}: the composition"));
                check(last.handled == *handled, &format!("{name}: whether the last key was handled"));
                check((last.selected >= 0) == *window, &format!("{name}: whether a window is open"));
            }
            Window(rule) => check(rule(&before, &last), &format!("{name}: the window moves as the rule says")),
        }
    }
    // Every segment of the table has an expectation and the other way round; the three of the Run dialog repeat strings of the others.
    for (name, _) in VM_KEY_STRINGS {
        check(name.starts_with("run-dialog-") || REPLAY_KEYS_MS.iter().any(|(n, _)| n == name), &format!("{name}: has an expectation"));
    }
    for (name, _) in REPLAY_KEYS_MS {
        check(VM_KEY_STRINGS.iter().any(|(n, _)| n == name), &format!("{name}: is in VM_KEY_STRINGS"));
    }
    check(VM_KEY_STRINGS.iter().filter(|(n, _)| n.starts_with("run-dialog-")).all(|(_, k)| VM_KEY_STRINGS.iter().filter(|(_, k2)| k2 == k).count() >= 2), "a Run dialog cell repeats a string above");
}

/// The expected values of the VM run in scheme 0 (docs/spec/windows-tip.md §4.6): every segment of `VM_KEY_STRINGS` on the real core in key scheme 0, printed as
/// `name<TAB>commit<TAB>handled<TAB>preedit<TAB>window first,selected,total<TAB>trace`, texts as `\uXXXX`. The trace has one entry per key, `H` (the core handled it) or `P` (it passed the key on
/// to the application) followed by what that key committed; the VM driver uses it to tell what a passed-on key (Tab, Backspace, Shift+A, ...) adds to or removes from the Notepad text.
/// Run once on the build machine before the VM run and give the output to the run.
#[test]
#[ignore = "run by hand: prints the scheme 0 outputs of the VM key strings"]
fn print_vm_keys_scheme0() {
    print_vm_keys(0);
}

/// The expected values of the VM run in scheme 1 (the A4 run): the same print as `print_vm_keys_scheme0` on an engine of key scheme 1, the outputs `replay_keys_ms` ties to the Microsoft
/// Zhuyin measurement. `run_segment` resets the engine before each segment, as in scheme 0.
#[test]
#[ignore = "run by hand: prints the scheme 1 outputs of the VM key strings"]
fn print_vm_keys_scheme1() {
    print_vm_keys(1);
}

fn print_vm_keys(scheme: u32) {
    let core = Direct::with_scheme(scheme);
    for (name, keys) in VM_KEY_STRINGS {
        let (commit, _, last) = run_segment(&core, keys);
        let win = if last.selected >= 0 { format!("{},{},{}", last.first, last.selected, last.total) } else { "-".to_string() };
        // The same keys once more, one entry per key (deterministic: `run_segment` resets first, and so does this).
        core.reset();
        let trace: Vec<String> = parse_keys(keys).into_iter().map(|k| {
            let s = core.key(k);
            format!("{}{}", if s.handled { 'H' } else { 'P' }, escape(&s.commit))
        }).collect();
        println!("{name}\t{}\t{}\t{}\t{win}\t{}", escape(&commit), last.handled, escape(&last.preedit), trace.join(" "));
    }
}

/// After `engine::warm_with` an engine of key scheme 1 holds nothing either, and the next replay sends what a cold scheme 1 engine sends.
#[test]
fn warm_up_leaves_no_trace_in_scheme_1() {
    let core = Direct::with_scheme(1);
    // SAFETY: a live engine of this test, used on this thread only.
    check(unsafe { engine::warm_with(core.0, &engine::WARM_KEYS) }, "the warm-up resets");
    let o = core.key(kind(ENTER));
    check(o.commit.is_empty() && o.preedit.is_empty() && o.selected == -1, "nothing is composed or committed after the warm-up");
    // The same segments, in the same order, on an engine that was never warmed: a trace of the warm-up would show in the first answers that differ.
    let cold = Direct::with_scheme(1);
    for (name, _) in REPLAY_KEYS_MS {
        check(run_segment(&core, keys_of(name)).2 == run_segment(&cold, keys_of(name)).2, &format!("{name}: after the warm-up the engine answers as one that never warmed up"));
    }
}

/// A key the core refuses in the middle of the warm-up stops it with a composition pending; the reset still empties a scheme 1 engine.
#[test]
fn warm_up_failing_midway_still_resets_in_scheme_1() {
    let core = Direct::with_scheme(1);
    let bad = Key { kind: 1, ch: 0xD800, modifiers: 0 };
    // SAFETY: a live engine used on this thread only.
    check(unsafe { engine::warm_with(core.0, &[chr('a'), chr('u'), bad, chr('6')]) }, "the reset after the failed warm-up works");
    let o = core.key(kind(ENTER));
    check(o.commit.is_empty() && o.preedit.is_empty() && o.selected == -1, "nothing is composed or committed after the failed warm-up");
}

/// docs/spec/windows-tip.md §5.2: the registry value to the scheme and the source of event 71. The read itself (`RegGetValueW`) is the one call `server::run` makes.
#[test]
fn the_key_scheme_value_is_read_as_the_spec_says() {
    use crate::server::key_scheme_from;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
    check(key_scheme_from(0, 0) == (0, 1), "a valid 0 is kept");
    check(key_scheme_from(0, 1) == (1, 1), "a valid 1 is kept");
    for v in [2, 3, 255, 0x8000_0000, u32::MAX] {
        check(key_scheme_from(0, v) == (1, 2), "a DWORD other than 0 or 1 gives 1, invalid");
    }
    check(key_scheme_from(ERROR_FILE_NOT_FOUND, 0) == (1, 0) && key_scheme_from(ERROR_PATH_NOT_FOUND, 0) == (1, 0), "no value gives 1, no value");
    for rc in [ERROR_MORE_DATA, ERROR_UNSUPPORTED_TYPE, 5, 87] {
        check(key_scheme_from(rc, 0) == (1, 2) && key_scheme_from(rc, 1) == (1, 2), "any other error gives 1, invalid");
    }
}

/// `Welcome` carries the full `ClientConfig` of the installed engine (the shared server's `key_scheme` is 0).
#[test]
fn the_welcome_carries_the_scheme_of_the_engine() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let until = Instant::now() + Duration::from_secs(10);
    let _c = loop {
        match Client::hello() {
            (c, ServerMsg::Welcome { build_hash, config }) if build_hash == proto::BUILD_HASH && config.key_scheme == 0 => break c,
            (_, ServerMsg::Refuse { reason: proto::REFUSE_LIMIT }) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => fail("the shared server's Welcome says scheme 0"),
        }
    };
    check(engine::key_scheme() == 0, "the installed engine's scheme");
}

/// WIN-W1/W2: `T_GET_CONFIG`, `T_PICK` (non-owner -> `core_error + took_over, handled=false`), `T_SET_ASCII`, `T_PAGE`, and `T_CLEAR_LEARNING` over the pipe.
#[test]
fn proto_5_config_and_stubs_work_over_pipe() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut c = Client::welcomed();
    match c.call(&ClientMsg::GetConfig) {
        ServerMsg::Config(cfg) => {
            let mut stripped = cfg;
            stripped.app_chat_state = proto::APP_CHAT_HIDDEN;
            check(stripped == engine::client_config() && cfg.config_gen == engine::config_gen(), "GetConfig returns live ClientConfig");
            let me = token::process_facts().need("own token");
            let eligible = crate::startup::may_toggle_app_chat(me.app_container.is_some(), me.restricted, me.elevated, me.integrity);
            check((cfg.app_chat_state != proto::APP_CHAT_HIDDEN) == eligible, "GetConfig overlays per-connection app_chat_state");
        }
        _ => fail("GetConfig did not return Config"),
    }
    for req in [ClientMsg::Pick { ctx: 1, index: 0 }, ClientMsg::SetAscii { ctx: 1, on: true }, ClientMsg::Page { ctx: 1, delta: 1 }, ClientMsg::Page { ctx: 1, delta: -1 }] {
        match c.call(&req) {
            ServerMsg::Out(o) => check(o.ran && !o.handled && proto::out_ok(&o), "pipe request returns valid non-handled Out"),
            _ => fail("pipe request did not return Out"),
        }
    }
    // Medium non-AC non-restricted client calling T_CLEAR_LEARNING gets Cleared { ok: false } in W1.
    check(c.call(&ClientMsg::ClearLearning) == ServerMsg::Cleared { ok: false }, "W1 ClearLearning returns Cleared { ok: false }");
}

/// WIN-W1 §1.3 / §3.1 (W1-02): a process whose image is not `<install_dir>\shanjie-settings.exe`
/// calling `T_GET_DIAG` is immediately disconnected with no response.
#[test]
fn non_settings_exe_calling_get_diag_is_disconnected_without_reply() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut c = Client::welcomed();
    c.send(&ClientMsg::GetDiag);
    check(c.pipe.read_frame(Some(Instant::now() + Duration::from_secs(3))).is_err(), "non-settings client gets no reply and is disconnected");
}

/// WIN-W1 §1.3 / §3.1 (W1-03): HKCU `REG_LINK` is rejected by `settings_reg::read_settings_from_key`,
/// falling back safely to defaults instead of following the symlink target.
#[test]
fn hkcu_reg_link_is_rejected_and_falls_back_to_defaults() {
    use crate::settings_reg;
    use windows::core::w as wide;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW, HKEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_LINK, REG_OPTION_CREATE_LINK,
        REG_OPTION_VOLATILE,
    };

    let pid = std::process::id();
    let hkcu = settings_reg::open_hkcu(KEY_READ | KEY_WRITE).need("RegOpenCurrentUser");
    let target_rel = format!(r"Software\shanjie-w1-test-target-{pid}");
    let link_rel = format!(r"Software\shanjie-w1-test-link-{pid}");
    let target_w: Vec<u16> = target_rel.encode_utf16().chain([0]).collect();
    let link_w: Vec<u16> = link_rel.encode_utf16().chain([0]).collect();

    // Create volatile target key with KeyScheme = 0 (non-default).
    let mut h_target = HKEY::default();
    // SAFETY: NUL-terminated path; closed and deleted below.
    let rc = unsafe { RegCreateKeyExW(hkcu.0, PCWSTR(target_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h_target, None) };
    check(rc == ERROR_SUCCESS, "create volatile target key");
    let zero = 0u32.to_le_bytes();
    // SAFETY: valid 4-byte DWORD buffer.
    check(unsafe { RegSetValueExW(h_target, wide!("KeyScheme"), None, REG_DWORD, Some(&zero)) } == ERROR_SUCCESS, "write KeyScheme=0 on target");
    // SAFETY: opened above.
    unsafe {
        let _ = RegCloseKey(h_target);
    }
    // Sanity check: reading target directly returns KeyScheme = 0.
    check(settings_reg::read_settings_from_key(hkcu.0, &target_rel).settings.key_scheme == 0, "target key reads KeyScheme=0");

    // Create volatile REG_LINK key pointing at the target key under HKCU.
    let facts = token::process_facts().need("own token");
    let sid = token::sid_string(&facts.user).need("user sid");
    let sym_target: Vec<u8> = format!(r"\Registry\User\{sid}\{target_rel}").encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut h_link = HKEY::default();
    // SAFETY: volatile REG_LINK key in current user's HKCU; value deleted and key removed below.
    let rc_link = unsafe {
        RegCreateKeyExW(hkcu.0, PCWSTR(link_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE | REG_OPTION_CREATE_LINK, KEY_WRITE, None, &mut h_link, None)
    };
    check(rc_link == ERROR_SUCCESS, "create volatile REG_LINK key");
    // SAFETY: valid UTF-16LE byte slice (no trailing NUL, as required by REG_LINK).
    let set_rc = unsafe { RegSetValueExW(h_link, wide!("SymbolicLinkValue"), None, REG_LINK, Some(&sym_target)) };
    check(set_rc == ERROR_SUCCESS, "set SymbolicLinkValue");
    // Must reject REG_LINK and return default KeyScheme = 1 (NOT 0 from target!).
    let got = settings_reg::read_settings_from_key(hkcu.0, &link_rel);
    check(got.settings.key_scheme == 1 && got.key_scheme_source == 2, "REG_LINK rejected and fell back to default KeyScheme=1");
    // Clean up link safely without following it.
    // SAFETY: open link handle; deleting SymbolicLinkValue first neutralises the link.
    unsafe {
        let _ = RegDeleteValueW(h_link, wide!("SymbolicLinkValue"));
        let _ = RegCloseKey(h_link);
        let _ = RegDeleteKeyW(hkcu.0, PCWSTR(link_w.as_ptr()));
    }
    // SAFETY: clean up volatile target key.
    unsafe {
        let _ = RegDeleteTreeW(hkcu.0, PCWSTR(target_w.as_ptr()));
    }
}

/// WIN-W1 §1.3 / §3.1 (W1-04): invalid DWORDs, wrong types, >256 `AppProfiles` entries and invalid names
/// never crash and clamp cleanly; `ReloadDriver` skips unrelated/no-op diffs without bumping `config_gen`.
#[test]
fn hkcu_invalid_values_and_app_profiles_cap_and_diff_noop() {
    use crate::settings_reg::{self, ReloadDriver};
    use shanjie_win_proto::settings::Settings;
    use windows::core::w as wide;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_VOLATILE, REG_SZ};

    let pid = std::process::id();
    let hkcu = settings_reg::open_hkcu(KEY_READ | KEY_WRITE).need("RegOpenCurrentUser");
    let base_rel = format!(r"Software\shanjie-w1-test-clamp-{pid}");
    let app_rel = format!(r"{base_rel}\AppProfiles");
    let base_w: Vec<u16> = base_rel.encode_utf16().chain([0]).collect();
    let app_w: Vec<u16> = app_rel.encode_utf16().chain([0]).collect();

    let mut h_base = HKEY::default();
    let mut h_app = HKEY::default();
    // SAFETY: volatile test keys under current user's HKCU, deleted below.
    unsafe {
        check(RegCreateKeyExW(hkcu.0, PCWSTR(base_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h_base, None) == ERROR_SUCCESS, "create base");
        let sz: Vec<u8> = "not-a-dword\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let _ = RegSetValueExW(h_base, wide!("KeyScheme"), None, REG_SZ, Some(&sz));
        let bad_dw = 999u32.to_le_bytes();
        let _ = RegSetValueExW(h_base, wide!("RerankLevel"), None, REG_DWORD, Some(&bad_dw));
        let _ = RegSetValueExW(h_base, wide!("FuzzyFlags"), None, REG_DWORD, Some(&bad_dw));
        let _ = RegCloseKey(h_base);

        check(RegCreateKeyExW(hkcu.0, PCWSTR(app_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h_app, None) == ERROR_SUCCESS, "create AppProfiles");
        let zero = 0u32.to_le_bytes();
        let _ = RegSetValueExW(h_app, wide!("bad name.exe"), None, REG_DWORD, Some(&zero));
        let _ = RegSetValueExW(h_app, wide!(".."), None, REG_DWORD, Some(&zero));
        for i in 0..270u32 {
            let n: Vec<u16> = format!("App{i:03}.EXE\0").encode_utf16().collect();
            let v = (i % 2).to_le_bytes();
            let _ = RegSetValueExW(h_app, PCWSTR(n.as_ptr()), None, REG_DWORD, Some(&v));
        }
        let _ = RegCloseKey(h_app);
    }

    let got = settings_reg::read_settings_from_key(hkcu.0, &base_rel);
    check(got.settings.key_scheme == 1 && got.key_scheme_source == 2, "wrong-type KeyScheme clamps to default 1");
    check(got.settings.rerank_level == 1, "out-of-range RerankLevel clamps to default 1");
    check(got.settings.fuzzy_flags == 0, "out-of-range FuzzyFlags clamps to 0");
    check(got.settings.app_profiles.len() == shanjie_win_proto::settings::APP_PROFILES_MAX, "AppProfiles capped at 256");
    check(!got.settings.app_profiles.contains_key("bad name.exe") && !got.settings.app_profiles.contains_key(".."), "invalid names filtered");

    // Clean up volatile key.
    // SAFETY: our own volatile test key.
    unsafe {
        let _ = RegDeleteTreeW(hkcu.0, PCWSTR(base_w.as_ptr()));
    }

    // ReloadDriver diff no-op: unchanged settings must not bump config_gen.
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    let gen_before = engine::config_gen();
    let mut driver = ReloadDriver::new(crate::testkit::repo_root().to_path_buf(), None, Settings::default());
    check(!driver.apply(Settings::default()), "identical settings diff is a no-op");
    check(engine::config_gen() == gen_before, "config_gen unchanged on no-op diff");
}

/// WIN-W1 §1.3 / Finding 2: connecting from the settings executable (matching `settings_exe`)
/// to poll `T_GET_CONFIG` / `T_GET_DIAG` must NOT record an `app_switch` entry, so diagnostics
/// remain `empty == true` until a real non-settings client connects.
#[test]
fn settings_app_connection_does_not_pollute_diag_and_empty_stays_true() {
    use crate::diag;
    use std::os::windows::ffi::OsStrExt;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    diag::init(true);
    let (_, empty0, text0) = diag::export();
    check(empty0 && text0.is_empty(), "diag starts empty");

    let me = token::process_facts().need("own token");
    let is_plain_medium = !me.elevated && me.integrity == token::MEDIUM_RID && me.app_container.is_none() && !me.restricted;
    let own_exe: Vec<u16> = std::env::current_exe().need("current_exe").as_os_str().encode_wide().collect();
    let pipe_str = format!(r"\\.\pipe\shanjie-host-settings-diag-test-{}", std::process::id());
    check(server::start_with_settings_exe(&pipe_str, 4, me, own_exe), "settings-diag test server starts");

    let pipe_w: Vec<u16> = pipe_str.encode_utf16().chain([0]).collect();
    let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
    let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
    // SAFETY: NUL-terminated pipe name.
    let h = unsafe { CreateFileW(PCWSTR(pipe_w.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("open settings-diag test pipe");
    let pipe = Pipe::new(h).need("event");

    // 1. Hello + GetConfig from a client whose image matches `settings_exe`.
    let hello = proto::encode_client(1, &ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: vec![] }).need("encode hello");
    pipe.write_all(&hello, deadline()).need("write hello");
    let f1 = pipe.read_frame(deadline()).need("read welcome");
    check(matches!(proto::decode_server(&f1), Some((1, ServerMsg::Welcome { .. }))), "settings-image Hello welcomed");

    let get_cfg = proto::encode_client(2, &ClientMsg::GetConfig).need("encode get_config");
    pipe.write_all(&get_cfg, deadline()).need("write get_config");
    let f2 = pipe.read_frame(deadline()).need("read config");
    check(matches!(proto::decode_server(&f2), Some((2, ServerMsg::Config(_)))), "settings-image GetConfig answered");

    // Host diag buffer MUST still be completely empty (settings self-connection was NOT recorded).
    let (_, empty1, text1) = diag::export();
    check(empty1 && text1.is_empty(), "settings-image Hello/GetConfig did not pollute diag buffer");

    // 2. Send T_GET_DIAG over the pipe: plain Medium gets `Diag { empty: true, text: [] }`;
    //    elevated CI/188 runner is strictly disconnected by `may_get_diag`.
    let get_diag = proto::encode_client(3, &ClientMsg::GetDiag).need("encode get_diag");
    pipe.write_all(&get_diag, deadline()).need("write get_diag");
    if is_plain_medium {
        let f3 = pipe.read_frame(deadline()).need("read diag");
        check(matches!(proto::decode_server(&f3), Some((3, ServerMsg::Diag { empty: true, ref text, .. })) if text.is_empty()), "T_GET_DIAG returns empty=true when only settings connected");
    } else {
        check(pipe.read_frame(Some(Instant::now() + Duration::from_secs(3))).is_err(), "elevated caller is still disconnected on T_GET_DIAG even when image matches");
    }
    drop(pipe);

    // 3. Positive control: connecting to the shared server (whose settings_exe is `shanjie-settings.exe`,
    //    not this test binary) DOES record an `app_switch` entry.
    let _c = Client::welcomed();
    let (_, empty2, text2) = diag::export();
    check(!empty2 && !text2.is_empty(), "non-settings client Hello records app_switch");
}

/// WIN-W6 §3.1: over the real pipe server, default mask `29` has `meme` and `beauty` on and `quotes` off,
/// and `ReloadDriver` hot-reloads `quotes` on and back off through `ShanjieShared`.
#[test]
fn pipe_server_default_mask_29_and_quotes_hot_reload() {
    use crate::settings_reg::ReloadDriver;
    use crate::testkit::{restore_test_baseline, Direct};
    use shanjie_win_proto::settings::Settings;

    const MEME_KEYS: &str = "d k 3 u 3 n k 4 n k 4"; // 可以色色
    const BEAUTY_KEYS: &str = "a o 6 h 9 3 e l space"; // 眉彩膏
    const QUOTES_KEYS: &str = "a 8 3 2 j / space a o 6"; // 馬冬梅

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    restore_test_baseline();

    let root = crate::testkit::repo_root();
    let src = Direct::with(0, true);
    // SAFETY: live engine exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let mut c = Client::welcomed();
    let ctx = 77;
    let type_word = |c: &mut Client, keys: &str| -> Vec<u16> {
        let mut last = None;
        for k in parse_keys(keys) {
            last = Some(c.keyk(ctx, k));
        }
        let _ = last.need("keys");
        c.keyk(ctx, kind(ENTER)).commit
    };

    check(type_word(&mut c, MEME_KEYS) == w("可以色色"), "pipe default mask 29 decodes meme");
    check(type_word(&mut c, BEAUTY_KEYS) == w("眉彩膏"), "pipe default mask 29 decodes beauty");
    check(type_word(&mut c, QUOTES_KEYS) != w("馬冬梅"), "pipe default mask 29 keeps quotes off");

    let mut initial = Settings::default();
    initial.key_scheme = 0;
    let mut driver = ReloadDriver::new(root.to_path_buf(), Some(shared), initial.clone());

    let mut quotes_on = initial.clone();
    quotes_on.pack_quotes = true;
    check(driver.apply(quotes_on), "ReloadDriver applies quotes=true");
    check(type_word(&mut c, QUOTES_KEYS) == w("馬冬梅"), "pipe hot-reloaded quotes=true decodes 馬冬梅");

    check(driver.apply(initial), "ReloadDriver restores default mask 29");
    check(type_word(&mut c, QUOTES_KEYS) != w("馬冬梅"), "pipe restored mask 29 turns quotes off");
    restore_test_baseline();
}

/// WIN-W7 §1.1 (a) / §3.1: cold-start `engine::load_with_settings` from HKCU `Layout = 1` + all W7 options
/// and `warm_with` / `warmed_with_settings` on `Layout = 1`.
#[test]
fn cold_start_layout_1_and_warm_with() {
    use crate::settings_reg;
    use shanjie_win_proto::settings::{self, HALF_PUNCT_DEFAULT_MASK};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_VOLATILE};

    let pid = std::process::id();
    let hkcu = settings_reg::open_hkcu(KEY_READ | KEY_WRITE).need("RegOpenCurrentUser");
    let rel = format!(r"Software\shanjie-w7-test-cold-{pid}");
    let rel_w: Vec<u16> = rel.encode_utf16().chain([0]).collect();

    let mut h = HKEY::default();
    // SAFETY: volatile test key under current user's HKCU, deleted below.
    unsafe {
        check(RegCreateKeyExW(hkcu.0, PCWSTR(rel_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h, None) == ERROR_SUCCESS, "create cold key");
        for (name, val) in [
            (settings::VAL_KEY_SCHEME, 0u32),
            (settings::VAL_LAYOUT, 1),
            (settings::VAL_PUNCT_LAYOUT, 1),
            (settings::VAL_HALF_PUNCT, 1),
            (settings::VAL_HALF_PUNCT_MASK, HALF_PUNCT_DEFAULT_MASK),
            (settings::VAL_ABBREVIATION, 1),
            (settings::VAL_FUZZY_FLAGS, 1),
            (settings::VAL_TONE3_SANDHI, 0),
        ] {
            let nw: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let bytes = val.to_le_bytes();
            check(RegSetValueExW(h, PCWSTR(nw.as_ptr()), None, REG_DWORD, Some(&bytes)) == ERROR_SUCCESS, "write cold DWORD");
        }
        let _ = RegCloseKey(h);
    }

    let got = settings_reg::read_settings_from_key(hkcu.0, &rel);
    // SAFETY: clean up volatile key.
    unsafe {
        let _ = RegDeleteTreeW(hkcu.0, PCWSTR(rel_w.as_ptr()));
    }

    check(got.settings.layout == 1 && got.settings.abbreviation && got.settings.fuzzy_flags == 1 && !got.settings.tone3_sandhi, "HKCU W7 values parsed");
    check(got.settings.punct_layout == 1 && got.settings.half_punct && got.settings.half_punct_mask == HALF_PUNCT_DEFAULT_MASK, "HKCU punct/half-punct parsed");

    let root = crate::testkit::repo_root();
    let e = engine::load_with_settings(root, &got.settings).need("cold-start load_with_settings Layout=1");
    let e = engine::warmed_with_settings(root, &got.settings, e).need("warmed_with_settings Layout=1");
    // Explicit warm_with check on Layout=1 leaves zero state behind.
    // SAFETY: `e` is uniquely owned by this test.
    check(unsafe { engine::warm_with(e, &engine::WARM_KEYS) }, "warm_with on Layout=1 succeeds");
    let core = Direct(e);
    let after_warm = core.key(kind(ENTER));
    check(after_warm.commit.is_empty() && after_warm.preedit.is_empty() && after_warm.selected == -1, "warm_with leaves no trace on Layout=1");

    // Verify all W7 cold-start options took effect on `e`:
    // 1. ETen `5`/`6` pass through, ETen `n e 3` -> `你`.
    for d in ['5', '6'] {
        let s = core.key(chr(d));
        check(!s.handled && s.commit.is_empty() && s.preedit.is_empty(), "ETen cold-start 5/6 pass through");
    }
    check(core.typed("n e 3").1 == w("你"), "ETen cold-start types 你");
    // 2. HalfPunct default mask: Shift+1 -> !; PunctLayout=1 + bit 17 off: Shift+' -> ；.
    check(core.typed("S+1").1 == w("!"), "cold-start HalfPunct Shift+1 -> !");
    check(core.typed("S+'").1 == w("；"), "cold-start PunctLayout=1 Shift+' -> ；");
    // 3. Fuzzy bit 0 (ㄣ/ㄥ): ETen `p 9 2 e y 3` (ㄆㄣˊ ㄧㄡˇ) -> 朋友.
    check(core.typed("p 9 2 e y 3").1 == w("朋友"), "cold-start Fuzzy bit 0 ㄣ/ㄥ -> 朋友");
    // 4. Tone3Sandhi=0: ETen `x o 2` (ㄨㄛˊ) is refused (unfinished ㄨㄛ stays).
    core.reset();
    for k in parse_keys("x o 2") {
        core.key(k);
    }
    check(core.key(kind(ENTER)).commit == w("ㄨㄛ"), "cold-start Tone3Sandhi=0 refuses ㄨㄛˊ");
    // 5. Abbreviation setter succeeds even with prediction=0.
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: live engine handle owned by `core`.
    let rc = unsafe { core_ffi::shanjie_engine_set_abbreviation(core.0, 1, &mut o) };
    if !o.is_null() {
        // SAFETY: output from core.
        unsafe { core_ffi::shanjie_output_free(o) };
    }
    check(rc == 0, "set_abbreviation succeeds cleanly when prediction=0");
}

/// WIN-W7 §1.1 (b), (c) & §3.1:
/// - `ClientConfig.layout` stays at the live `g.eng`'s layout while `pending_eng` is queued and on rebuild failure;
/// - Non-rebuild setters arriving while `pending_eng` is queued survive the swap into `g.eng`;
/// - `ClientConfig.layout` and `Out.config_gen` update atomically on swap (both commit-end and `Release`).
#[test]
fn layout_hot_swap_invariants_and_pending_setter_retention() {
    use crate::settings_reg::ReloadDriver;
    use crate::testkit::restore_test_baseline;
    use shanjie_win_proto::settings::{Settings, HALF_PUNCT_DEFAULT_MASK};

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();
    let root = crate::testkit::repo_root();
    let src = Direct::with(0, true);
    // SAFETY: `src.0` is live and exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("share succeeds");
    let shared_for_fail = unsafe { engine::share(src.0) }.need("second share succeeds");
    drop(src);

    let mut c = Client::welcomed();
    let ctx = 77;
    // Start active composition on Standard layout (0).
    c.key(ctx, 's');
    c.key(ctx, 'u');
    let comp = c.key(ctx, '3');
    check(comp.preedit == w("你"), "active composition started on Standard");
    check(engine::client_config().layout == 0, "live ClientConfig.layout is 0");

    // 1. Rebuild Layout=1 outside SHARED and install while composition is active -> parked in pending_eng.
    let mut cfg1 = Settings::default();
    cfg1.key_scheme = 0;
    cfg1.layout = 1;
    cfg1.rerank = true;
    let eng_eten = engine::rebuild_from_shared(&shared, root, &cfg1).need("rebuild Layout=1");
    let gen_parked = engine::install_rebuilt(eng_eten, &cfg1);
    check(engine::probe::has_pending_eng(), "Layout=1 engine parked in pending_eng while composing");
    check(engine::client_config().layout == 0, "Invariant (b): ClientConfig.layout stays 0 while pending_eng is queued");
    match c.call(&ClientMsg::GetConfig) {
        ServerMsg::Config(wire_cfg) => check(wire_cfg.layout == 0 && wire_cfg.config_gen == gen_parked, "pipe GetConfig sees layout 0 while parked"),
        _ => fail("GetConfig did not return Config"),
    }

    // 2. Apply non-rebuild W7 setters while pending_eng is queued -> must apply to pending_eng AND keep ClientConfig.layout == 0!
    let mut cfg_mid = cfg1.clone();
    cfg_mid.key_scheme = 1;
    cfg_mid.fuzzy_flags = 1;
    cfg_mid.tone3_sandhi = false;
    cfg_mid.abbreviation = true;
    cfg_mid.punct_layout = 1;
    cfg_mid.half_punct = true;
    cfg_mid.half_punct_mask = HALF_PUNCT_DEFAULT_MASK;
    cfg_mid.demote_sensitive = false;
    let gen_mid = engine::apply_settings_in_place(&cfg_mid);
    check(gen_mid > gen_parked, "non-rebuild setters bumped config_gen");
    let mid_cc = engine::client_config();
    check(mid_cc.layout == 0, "Invariant (b): ClientConfig.layout STILL 0 after in-place update while parked");
    check(mid_cc.key_scheme == 1 && mid_cc.punct_layout == 1 && mid_cc.half_punct_mask == HALF_PUNCT_DEFAULT_MASK && mid_cc.abbreviation, "non-layout ClientConfig updated");

    // Active g.eng still runs Standard layout (0): `j i 3` -> `我`.
    c.key(ctx, 'j');
    c.key(ctx, 'i');
    let comp2 = c.key(ctx, '3');
    check(comp2.preedit == w("你我") && comp2.config_gen == gen_mid, "active composition still uses Standard engine");

    // 3. Ending composition promotes pending_eng atomically updating ClientConfig.layout=1 & Out.config_gen!
    let committed = c.keyk(ctx, kind(ENTER));
    check(committed.commit == w("你我") && committed.preedit.is_empty(), "Enter commits active composition");
    check(!engine::probe::has_pending_eng(), "pending_eng promoted on composition end");
    check(committed.config_gen > gen_mid && committed.config_gen == engine::config_gen(), "Out.config_gen bumped atomically at swap");
    let live_cc = engine::client_config();
    check(live_cc.layout == 1 && live_cc.key_scheme == 1 && live_cc.punct_layout == 1 && live_cc.half_punct_mask == HALF_PUNCT_DEFAULT_MASK && live_cc.abbreviation, "ClientConfig updated atomically on swap");
    match c.call(&ClientMsg::GetConfig) {
        ServerMsg::Config(wire_cfg) => check(wire_cfg == live_cc, "pipe GetConfig matches atomic swapped ClientConfig"),
        _ => fail("GetConfig did not return Config"),
    }

    // 4. Verify Invariant (c): all setters applied while queued are active on the newly swapped ETen engine!
    let pass5 = c.key(ctx, '5');
    check(!pass5.handled && pass5.commit.is_empty(), "ETen 5 passes through after swap");
    for k in parse_keys("n e 3 space") {
        c.keyk(ctx, k);
    }
    let after_sp = c.keyk(ctx, kind(ENTER));
    check(after_sp.commit == w("你 "), "ETen layout + KeyScheme=1 retained across pending_eng swap");
    // Under KeyScheme=1 (MS), Rule 2m bypasses HalfPunct/PunctLayout so S+1 (`!`) and S+' (`"`) pass through in S0.
    let s1_ms = c.keyk(ctx, parse_keys("S+1")[0]);
    check(!s1_ms.handled && s1_ms.commit.is_empty(), "KeyScheme=1 Rule 2m passes S+1 through in S0");
    let sq_ms = c.keyk(ctx, parse_keys("S+'")[0]);
    check(!sq_ms.handled && sq_ms.commit.is_empty(), "KeyScheme=1 Rule 2m passes S+' through in S0");
    // Switch ONLY KeyScheme -> 0 (leaving PunctLayout=1 and HalfPunct=1 untouched) to prove both were retained across the swap.
    let mut cfg_mac = cfg_mid.clone();
    cfg_mac.key_scheme = 0;
    let gen_mac = engine::apply_settings_in_place(&cfg_mac);
    check(gen_mac > committed.config_gen && engine::client_config().key_scheme == 0, "in-place KeyScheme=0 update");
    c.keyk(ctx, parse_keys("S+1")[0]);
    c.keyk(ctx, parse_keys("S+'")[0]);
    check(c.keyk(ctx, kind(ENTER)).commit == w("!；"), "HalfPunct=1 + PunctLayout=1 retained across swap");
    engine::apply_settings_in_place(&cfg_mid);
    for k in parse_keys("p 9 2 e y 3") {
        c.keyk(ctx, k);
    }
    check(c.keyk(ctx, kind(ENTER)).commit == w("朋友"), "FuzzyFlags=1 retained across swap");
    let mut xo2_last = c.keyk(ctx, chr('x'));
    for ch in ['o', '2'] {
        xo2_last = c.keyk(ctx, chr(ch));
    }
    check(
        xo2_last.preedit == w("ㄨㄛˊ") && xo2_last.active_span_utf16_start == 0 && xo2_last.active_span_utf16_len == 3,
        "Tone3Sandhi=0 retained across swap (ㄨㄛˊ stays unconverted under KeyScheme=1 rule 10m)",
    );
    check(c.keyk(ctx, kind(ESC)).preedit.is_empty(), "Esc clears unfinished ㄨㄛˊ");

    // 5. Rebuild failure via ReloadDriver preserves live ClientConfig.layout == 1.
    let bad_dir = std::env::temp_dir().join(format!("shanjie-w7-bad-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bad_dir);
    let _ = std::fs::create_dir_all(bad_dir.join("data").join("packs").join("acg-add.tsv"));
    let mut driver = ReloadDriver::new(bad_dir.clone(), Some(shared_for_fail), cfg_mid.clone());
    let mut want_std = cfg_mid.clone();
    want_std.layout = 0;
    want_std.pack_acg = true;
    check(driver.apply(want_std), "ReloadDriver processed diff");
    let _ = std::fs::remove_dir_all(&bad_dir);
    check(engine::client_config().layout == 1, "Invariant (b): rebuild failure keeps ClientConfig.layout=1");
    for k in parse_keys("n e 3") {
        c.keyk(ctx, k);
    }
    check(c.keyk(ctx, kind(ENTER)).commit == w("你"), "live ETen engine survives rebuild failure");

    // 6. Also verify Release promotes queued pending_eng (switching back 1 -> 0) and updates ClientConfig atomically.
    c.key(ctx, 'n');
    c.key(ctx, 'e');
    c.key(ctx, '3');
    let mut back0 = Settings::default();
    back0.key_scheme = 0;
    back0.layout = 0;
    back0.rerank = true;
    let eng_std = engine::rebuild_from_shared(&shared, root, &back0).need("rebuild Layout=0");
    let gen_parked_0 = engine::install_rebuilt(eng_std, &back0);
    check(engine::probe::has_pending_eng() && engine::client_config().layout == 1, "Layout=0 parked while composing on ETen");
    c.send(&ClientMsg::Release { ctx });
    let until = Instant::now() + Duration::from_secs(3);
    while engine::probe::has_pending_eng() {
        check(Instant::now() < until, "Release promoted pending_eng");
        std::thread::sleep(Duration::from_millis(10));
    }
    check(engine::client_config().layout == 0 && engine::config_gen() > gen_parked_0, "Release atomically updated layout=0 and config_gen");
    restore_test_baseline();
}

/// WIN-W7 §3.1: fuzzy 4 pairs, adjacent-key (Standard on, ETen off), one-symbol (both layouts),
/// tone3 on/off, ETen hot-swap typing, McBopomofo punct diff keys, half-punct default mask, and Abbreviation wiring.
#[test]
fn w7_input_options_behavior_and_combinations() {
    use crate::settings_reg::ReloadDriver;
    use crate::testkit::restore_test_baseline;
    use shanjie_win_proto::settings::{Settings, HALF_PUNCT_DEFAULT_MASK};

    // 1. Fuzzy 4 sound pairs (bits 0..=3): off differs, on matches.
    let pair_cases: [(u32, &str, &str); 4] = [
        (1 << 0, "q p 6 u . 3", "朋友"),      // ㄣ/ㄥ: ㄆㄣˊ ㄧㄡˇ -> 朋友
        (1 << 1, "y space 2 l 4", "知道"),    // ㄓ/ㄗ: ㄗ ㄉㄠˋ -> 知道
        (1 << 2, "h space z 0 4", "吃飯"),    // ㄔ/ㄘ: ㄘ ㄈㄢˋ -> 吃飯
        (1 << 3, "n 4 f u / 6", "事情"),      // ㄕ/ㄙ: ㄙˋ ㄑㄧㄥˊ -> 事情
    ];
    for (bit, keys, want) in pair_cases {
        let mut s_off = Settings::default();
        s_off.key_scheme = 0;
        s_off.fuzzy_flags = 0;
        let off = Direct::with_settings(&s_off).typed(keys).1;
        check(off != w(want), &format!("fuzzy bit {bit:#x} off differs from {want}"));

        let mut s_on = s_off;
        s_on.fuzzy_flags = bit;
        let on = Direct::with_settings(&s_on).typed(keys).1;
        check(on == w(want), &format!("fuzzy bit {bit:#x} on decodes {want}"));
    }

    // 2. Adjacent-key (bit 4): Standard accepts ㄅㄩ (`1 m space`), ETen ignores bit 4 (`b u space` stays ㄅㄩ).
    let mut adj_std = Settings::default();
    adj_std.key_scheme = 0;
    adj_std.fuzzy_flags = 1 << 4;
    let std_core = Direct::with_settings(&adj_std);
    std_core.reset();
    let std_out = parse_keys("1 m space").into_iter().map(|k| std_core.key(k)).last().need("keys");
    check(std_out.preedit != w("ㄅㄩ") && !std_out.preedit.is_empty(), "Standard bit 4 accepts adjacent-key ㄅㄩ");

    let mut adj_eten = adj_std;
    adj_eten.layout = 1;
    let eten_core = Direct::with_settings(&adj_eten);
    eten_core.reset();
    let eten_out = parse_keys("b u space").into_iter().map(|k| eten_core.key(k)).last().need("keys");
    check(eten_out.preedit == w("ㄅㄩ"), "ETen ignores bit 4 adjacent-key");

    // 3. One-symbol (bit 5): ㄨㄛˇ ㄒㄧㄟˇ ㄑㄩˋ -> 我想去 in BOTH Standard and ETen (and refused when off).
    let mut one_std = Settings::default();
    one_std.key_scheme = 0;
    one_std.fuzzy_flags = 0;
    let off_core = Direct::with_settings(&one_std);
    off_core.reset();
    for k in parse_keys("j i 3 v u o 3 f m 4") {
        off_core.key(k);
    }
    check(off_core.key(kind(ENTER)).commit != w("我想去"), "bit 5 off refuses ㄒㄧㄟˇ");

    one_std.fuzzy_flags = 1 << 5;
    check(Direct::with_settings(&one_std).typed("j i 3 v u o 3 f m 4").1 == w("我想去"), "Standard bit 5 decodes 我想去");
    let mut one_eten = one_std;
    one_eten.layout = 1;
    check(Direct::with_settings(&one_eten).typed("x o 3 c e q 3 7 u 4").1 == w("我想去"), "ETen bit 5 decodes 我想去");

    // 4. Tone3 sandhi on vs off (ㄨㄛˊ = `j i 6` on Standard).
    // Disable English-in-Chinese so rejected `j i 6` stays Zhuyin (`ㄨㄛ`) instead of entering an English run.
    let mut t3_on = Settings::default();
    t3_on.key_scheme = 0;
    t3_on.english = false;
    t3_on.tone3_sandhi = true;
    check(Direct::with_settings(&t3_on).typed("j i 6").1 == w("我"), "tone3 on accepts ㄨㄛˊ as 我");
    let mut t3_off = t3_on;
    t3_off.tone3_sandhi = false;
    check(Direct::with_settings(&t3_off).typed("j i 6").1 == w("ㄨㄛ"), "tone3 off refuses ㄨㄛˊ");

    // 5. McBopomofo punct_layout (1) vs Apple (0) diff keys.
    let mut pl0 = Settings::default();
    pl0.key_scheme = 0;
    pl0.punct_layout = 0;
    let mut pl1 = pl0.clone();
    pl1.punct_layout = 1;
    let (c0, c1) = (Direct::with_settings(&pl0), Direct::with_settings(&pl1));
    check(c0.typed("'").1 == w("‘") && c1.typed("'").1 == w("、"), "punct_layout ' diff");
    check(c0.typed("S+'").1 == w("“") && c1.typed("S+'").1 == w("；"), "punct_layout Shift+' diff");
    check(c0.typed("\\").1 == w("、") && c1.typed("\\").1 == w("＼"), "punct_layout \\ diff");
    for (k, want) in [("S+2", "＠"), ("S+3", "＃"), ("S+4", "＄"), ("S+5", "％"), ("S+6", "︿"), ("S+7", "＆"), ("S+8", "＊")] {
        c0.reset();
        let s0 = c0.key(parse_keys(k)[0]);
        check(!s0.handled && s0.commit.is_empty(), &format!("Apple {k} passes through"));
        check(c1.typed(k).1 == w(want), &format!("McBopomofo {k} -> {want}"));
    }

    // 6. Half-width punctuation default mask (0x0060_99FF): ! / @ half-width, ， full-width, Down offers ！.
    let mut hp = Settings::default();
    hp.key_scheme = 0;
    hp.half_punct = true;
    hp.half_punct_mask = HALF_PUNCT_DEFAULT_MASK;
    let hp_core = Direct::with_settings(&hp);
    check(hp_core.typed("S+1 S+2 S+,").1 == w("!@，"), "half_punct default mask outputs !@，");
    hp_core.reset();
    hp_core.key(parse_keys("S+1")[0]);
    let w_out = hp_core.key(kind(DOWN));
    check(w_out.selected >= 0 && w_out.candidates.contains(&w("！")), "Down on half-width ! offers full-width ！ alternative");

    // 7. ReloadDriver hot-reload for ETen typing + Abbreviation setter wiring on shared host.
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();
    let root = crate::testkit::repo_root();
    let src = Direct::with(0, true);
    // SAFETY: `src.0` is live and exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("share succeeds");
    drop(src);
    let mut driver = ReloadDriver::new(root.to_path_buf(), Some(shared), Settings { key_scheme: 0, rerank: true, ..Settings::default() });
    let mut eten_abbr = Settings { key_scheme: 0, layout: 1, abbreviation: true, rerank: true, ..Settings::default() };
    check(driver.apply(eten_abbr.clone()), "ReloadDriver applies ETen + Abbreviation");
    check(engine::client_config().layout == 1 && engine::client_config().abbreviation, "ClientConfig reflects ETen + Abbreviation");
    let mut cli = Client::welcomed();
    for k in parse_keys("m e - 2 t e 8 space") {
        cli.keyk(51, k);
    }
    check(cli.keyk(51, kind(ENTER)).commit == w("明天"), "ETen hot-swap types 明天");
    // Switch back to Standard baseline.
    eten_abbr.layout = 0;
    eten_abbr.abbreviation = false;
    check(driver.apply(eten_abbr), "ReloadDriver restores Standard");
    restore_test_baseline();
}

/// Windows built-in public punctuation table (`docs/spec/windows-tip.md` §3.4, §4.6;
/// `docs/spec/keys-and-composition.md` §8.3): `engine::load` and `engine::rebuild_from_shared`
/// install `WINDOWS_PUNCT_TABLE` via `shanjie_engine_set_punctuation` (rc == 0), adding
/// `……` / `⋯⋯` under `。` and `——` under `、` and `～` while keeping all `DEFAULT_PUNCT` rows intact.
#[test]
fn windows_punctuation_table_works_in_loaded_and_rebuilt_engines() {
    use shanjie_win_proto::settings::Settings;

    let pick_direct = |core: &Direct, seq: &str, target: &str| -> Vec<u16> {
        core.reset();
        for k in parse_keys(seq) {
            let _ = core.key(k);
        }
        let open = core.key(kind(DOWN));
        check(open.selected == 0 && !open.candidates.is_empty(), "down opens punctuation candidates");
        let want = w(target);
        let pos = open.candidates.iter().position(|c| *c == want).need("target alternative present");
        let digit = char::from_digit((pos + 1) as u32, 10).need("single-digit index");
        let picked = core.key(chr(digit));
        check(picked.selected == -1 && picked.preedit == want, "digit pick updates preedit");
        let committed = core.key(kind(ENTER));
        check(committed.preedit.is_empty(), "enter commits punctuation");
        committed.commit
    };

    let check_punct_on_direct = |core: &Direct| {
        // `。` -> includes both `……` (U+2026 U+2026) and `⋯⋯` (U+22EF U+22EF); picking `……` commits exact `……`.
        core.reset();
        for k in parse_keys("S+.") {
            let _ = core.key(k);
        }
        let open = core.key(kind(DOWN));
        check(open.selected == 0, "period down opens candidates");
        check(open.candidates.contains(&w("\u{2026}\u{2026}")) && open.candidates.contains(&w("\u{22EF}\u{22EF}")), "period candidates include …… and ⋯⋯");
        check(pick_direct(core, "S+.", "\u{2026}\u{2026}") == w("\u{2026}\u{2026}"), "picking …… commits exact ……");

        // `、` (`\` and `C+\`) and `～` (`S+``) -> include `——` (U+2014 U+2014) and commit exact `——`.
        for seq in ["\\", "C+\\", "S+`"] {
            core.reset();
            for k in parse_keys(seq) {
                let _ = core.key(k);
            }
            let open = core.key(kind(DOWN));
            check(open.selected == 0 && open.candidates.contains(&w("\u{2014}\u{2014}")), "candidates include ——");
            check(pick_direct(core, seq, "\u{2014}\u{2014}") == w("\u{2014}\u{2014}"), "picking —— commits exact ——");
        }

        // All existing DEFAULT_PUNCT marks keep their original alternatives intact.
        for (seq, want) in [
            ("S+,", &["，", "〈", "《", "︿", "︽"][..]),
            ("S+;", &["：", "；"][..]),
            ("[", &["「", "『", "《", "〔", "｛", "〈", "【", "〖"][..]),
            ("]", &["」", "』", "》", "〕", "｝", "〉", "】", "〗"][..]),
            ("S+[", &["『", "「", "《", "〔", "｛", "〈", "【", "〖"][..]),
            ("S+]", &["』", "」", "》", "〕", "｝", "〉", "】", "〗"][..]),
            ("'", &["‘", "’"][..]),
            ("S+'", &["“", "”"][..]),
        ] {
            core.reset();
            for k in parse_keys(seq) {
                let _ = core.key(k);
            }
            let open = core.key(kind(DOWN));
            let expected: Vec<Vec<u16>> = want.iter().map(|s| w(s)).collect();
            check(open.selected == 0 && open.candidates == expected, "DEFAULT_PUNCT alternatives preserved");
        }
    };

    // 1. Direct engine in KeyScheme 0 (Mac): WINDOWS_PUNCT_TABLE expands …… / ⋯⋯ / —— and DEFAULT_PUNCT alternatives.
    //    Direct engine in KeyScheme 1 (MS default): no punctuation candidate table (`C+.` + `Down` lists only `。`;
    //    `\` / `S+`` pass through in S0 and list only `\` / `~` in S2). Also assert C ABI rc == 0 (idempotent re-apply).
    let s0 = Direct::with_scheme(0);
    check_punct_on_direct(&s0);

    let s1 = Direct::with_scheme(1);
    // SAFETY: live engine handle on this thread; `apply_windows_punctuation_raw` checks rc == 0.
    check(unsafe { engine::apply_windows_punctuation_raw(s1.0) }, "shanjie_engine_set_punctuation returns 0 on idempotent re-apply");
    let check_ms_no_punct_table = |core: &Direct| {
        for (seq, want) in [("C+,", "，"), ("C+.", "。"), ("C+;", "；"), ("C+'", "、"), ("C+[", "【"), ("C+]", "】")] {
            core.reset();
            for k in parse_keys(seq) {
                let _ = core.key(k);
            }
            let open = core.key(kind(DOWN));
            check(open.selected == 0 && open.candidates == vec![w(want)], "scheme 1 punct Down lists only typed mark");
            let seven = core.key(chr('7'));
            check(seven.handled && seven.preedit == w(want) && seven.selected == 0, "scheme 1 C+. + Down + 7 keeps 。");
            let chosen = core.key(kind(ENTER));
            check(chosen.preedit == w(want) && chosen.selected == -1, "Enter closes without ……/⋯⋯");
        }
        // `C+\` passes through in S0; `\` and `S+`` pass through in S0 and list only half-width ASCII in S2.
        core.reset();
        let cbs = core.key(parse_keys("C+\\")[0]);
        check(!cbs.handled && cbs.commit.is_empty(), "scheme 1 Ctrl+\\ passes through");
        for (seq, want) in [("\\", "\\"), ("S+`", "~")] {
            core.reset();
            let s0_out = core.key(parse_keys(seq)[0]);
            check(!s0_out.handled && s0_out.commit.is_empty(), "scheme 1 symbol passes through in S0");
            core.reset();
            for k in parse_keys("s u 3") {
                let _ = core.key(k);
            }
            let s2_sym = core.key(parse_keys(seq)[0]);
            check(s2_sym.handled && s2_sym.preedit.ends_with(&w(want)), "scheme 1 symbol inserts half-width in S2");
            let open = core.key(kind(DOWN));
            check(open.selected == 0 && open.candidates == vec![w(want)], "scheme 1 half-width Down lists only typed ASCII");
        }
    };
    check_ms_no_punct_table(&s1);

    // 2. Rebuilt engine via `rebuild_from_shared` also installs the Windows punctuation table (active in scheme 0, bypassed in scheme 1).
    // SAFETY: live engine exclusive to this thread.
    let shared = unsafe { engine::share(s1.0) }.need("shanjie_engine_share succeeds");
    let mut cfg0 = Settings::default();
    cfg0.key_scheme = 0;
    let rebuilt0 = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &cfg0).need("rebuild_from_shared scheme 0 succeeds");
    let rebuilt0 = std::mem::ManuallyDrop::new(rebuilt0);
    let rebuilt0_direct = Direct(rebuilt0.as_ptr()); // `Direct::drop` frees the handle via `shanjie_engine_free`.
    check_punct_on_direct(&rebuilt0_direct);

    let mut cfg1 = Settings::default();
    cfg1.key_scheme = 1;
    let rebuilt1 = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &cfg1).need("rebuild_from_shared scheme 1 succeeds");
    let rebuilt1 = std::mem::ManuallyDrop::new(rebuilt1);
    let rebuilt1_direct = Direct(rebuilt1.as_ptr());
    check_ms_no_punct_table(&rebuilt1_direct);
}

/// Real pipe server integration check for Windows punctuation candidates (`……`, `⋯⋯`, `——`).
#[test]
fn pipe_server_punctuation_candidates_commit_ellipsis_and_em_dash() {
    use crate::testkit::restore_test_baseline;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    restore_test_baseline();

    let mut c = Client::welcomed();
    let ctx = 88;
    let pick_pipe = |c: &mut Client, seq: &str, want_both: &[&str], target: &str| -> Vec<u16> {
        for k in parse_keys(seq) {
            let _ = c.keyk(ctx, k);
        }
        let open = c.keyk(ctx, kind(DOWN));
        check(open.candidate_selected == 0, "pipe down opens punctuation candidates");
        for item in want_both {
            check(open.candidates.contains(&w(item)), "pipe punctuation candidates contain expected item");
        }
        let pos = open.candidates.iter().position(|x| *x == w(target)).need("target in pipe candidates");
        let digit = char::from_digit((pos + 1) as u32, 10).need("single-digit index");
        let picked = c.key(ctx, digit);
        check(picked.candidate_selected == -1 && picked.preedit == w(target), "pipe digit pick updates preedit");
        let committed = c.keyk(ctx, kind(ENTER));
        check(committed.preedit.is_empty(), "pipe enter clears preedit");
        committed.commit
    };

    check(
        pick_pipe(&mut c, "S+.", &["\u{2026}\u{2026}", "\u{22EF}\u{22EF}"], "\u{2026}\u{2026}") == w("\u{2026}\u{2026}"),
        "pipe commits exact …… from 。",
    );
    check(
        pick_pipe(&mut c, "\\", &["\u{2014}\u{2014}"], "\u{2014}\u{2014}") == w("\u{2014}\u{2014}"),
        "pipe commits exact —— from 、",
    );
    check(
        pick_pipe(&mut c, "S+`", &["\u{2014}\u{2014}"], "\u{2014}\u{2014}") == w("\u{2014}\u{2014}"),
        "pipe commits exact —— from ～",
    );
}

struct RestoreHostBaseline;
impl Drop for RestoreHostBaseline {
    fn drop(&mut self) {
        crate::testkit::restore_test_baseline();
    }
}

fn pipe_wait_pred_snapshot(c: &mut Client, ctx: u64, mut acked: u64, initial: Out) -> Out {
    if !initial.pred_pending && !initial.candidates.is_empty() {
        return initial;
    }
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, p) = c.poll(ctx, acked);
        match p.what {
            PollResult::Snapshot { snap, out } => {
                check(proto::snapshot_ok(&out), "pipe pred snapshot passes snapshot_ok");
                acked = snap;
                if !out.pred_pending || !out.candidates.is_empty() {
                    return out;
                }
            }
            PollResult::Running => {
                if Instant::now() > until {
                    fail("timed out waiting for pipe prediction snapshot");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            PollResult::Idle => {
                if Instant::now() > until {
                    fail("pipe poll went Idle before delivering prediction snapshot");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// WIN-W2 §3.1: passive prediction bar over pipe -> `Tab` enters -> `Esc` exits -> digit `'1'` selects ->
/// `T_PICK` selects (including non-owner `core_error+took_over`, out-of-range `rc == 2`, and `RR` in-flight no-catch_up).
#[test]
fn prediction_row_tab_digit_esc_and_t_pick_over_pipe() {
    use engine::probe;
    use shanjie_win_proto::settings::Settings;
    use std::sync::atomic::Ordering;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreHostBaseline;
    installed();
    quiet();

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = true;
    engine::apply_settings_in_place(&cfg);

    let mut a = Client::welcomed();
    let mut b = Client::welcomed();
    let ctx = 21;

    // 1. Type `'s'` (ㄋ): passive vertical prediction row arrives over pipe.
    let o0 = a.key(ctx, 's');
    let passive = pipe_wait_pred_snapshot(&mut a, ctx, 0, o0);
    check(
        passive.candidate_selected == -1 && passive.candidate_vertical == 2 && !passive.candidates.is_empty() && proto::out_ok(&passive),
        "pipe delivers passive vertical prediction row",
    );

    // 2. `Tab` enters prediction row (`candidate_selected == 0`), `Esc` exits back to passive (`-1`).
    let tab_key = parse_keys("tab")[0];
    let entered = a.keyk(ctx, tab_key);
    check(
        entered.handled && entered.candidate_selected == 0 && entered.candidate_vertical == 2 && !entered.candidates.is_empty(),
        "Tab enters prediction row",
    );
    let exited = a.keyk(ctx, kind(ESC));
    check(exited.handled && exited.candidate_selected == -1 && exited.candidate_vertical == 2, "Esc exits prediction row back to passive");

    // 3. Re-enter prediction row with `Tab`, then digit `'1'` selects item 0.
    let re_entered = a.keyk(ctx, tab_key);
    check(re_entered.handled && re_entered.candidate_selected == 0 && !re_entered.candidates.is_empty(), "Tab re-enters prediction row");
    let want_first = re_entered.candidates[0].clone();
    let d1 = a.key(ctx, '1');
    check(d1.handled && d1.preedit == want_first, "digit 1 selects item 0 from entered prediction row");

    a.send(&ClientMsg::Release { ctx });
    std::thread::sleep(Duration::from_millis(50));

    // 4. `T_PICK` error paths & happy path over pipe.
    a.key(ctx, 's');
    a.key(ctx, 'u');
    let o_ni = a.key(ctx, '3');
    let row_before_pick = pipe_wait_pred_snapshot(&mut a, ctx, 0, o_ni);
    check(row_before_pick.candidate_selected == -1 && !row_before_pick.candidates.is_empty(), "passive row open before T_PICK");

    // Non-owner `Pick` touches nothing and returns `core_error: true, took_over: true, handled: false`.
    match b.call(&ClientMsg::Pick { ctx, index: 0 }) {
        ServerMsg::Out(o) => check(o.ran && o.core_error && o.took_over && !o.handled && proto::out_ok(&o), "non-owner T_PICK rejected without takeover"),
        _ => fail("non-owner T_PICK did not return Out"),
    }

    // Out-of-range `Pick(99)` returns `core_error: true, handled: false` without resetting composition.
    match a.call(&ClientMsg::Pick { ctx, index: 99 }) {
        ServerMsg::Out(o) => check(o.ran && o.core_error && !o.took_over && !o.handled && proto::out_ok(&o), "out-of-range T_PICK returns core_error, handled=false"),
        _ => fail("out-of-range T_PICK did not return Out"),
    }

    // Valid `Pick(0)` selects item 0 and invokes `pred_take`.
    let t_before = probe::PRED_TAKE_CALLS.load(Ordering::SeqCst);
    match a.call(&ClientMsg::Pick { ctx, index: 0 }) {
        ServerMsg::Out(o) => check(o.ran && !o.core_error && o.handled && !o.preedit.is_empty() && !o.pred_pending && o.candidates.is_empty() && proto::out_ok(&o), "valid T_PICK selects prediction"),
        _ => fail("valid T_PICK did not return Out"),
    }
    check(probe::PRED_TAKE_CALLS.load(Ordering::SeqCst) > t_before, "T_PICK invokes pred_take");

    a.send(&ClientMsg::Release { ctx });
    std::thread::sleep(Duration::from_millis(50));

    // 5. `T_PICK` while `RR` is in flight (`GATE` held): returns immediately without `catch_up` (`ENTER_WAITS` unchanged).
    {
        let _rr_gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut last = Out { ran: true, core_error: false, handled: true, took_over: false, config_gen: 0, pending: false, pred_pending: false, commit: Vec::new(), preedit: Vec::new(), cursor_utf16: 0, candidate_selected: -1, candidate_first: 0, candidate_total: 0, candidate_vertical: 0, candidate_columns: 0, english_run_utf16_start: 0, english_run_utf16_len: 0, active_span_utf16_start: 0, active_span_utf16_len: 0, candidates: Vec::new() };
        for k in parse_keys("j i 3 2 / 3 u space v u 8 4 y 9 4 e j i 4 f m 4") {
            last = a.keyk(ctx, k);
        }
        check(last.pending && (last.pred_pending || !last.candidates.is_empty()), "SENTENCE starts RR job and schedules prediction under GATE");
        let pred_row = pipe_wait_pred_snapshot(&mut a, ctx, 0, last);
        check(!pred_row.candidates.is_empty() && pred_row.candidate_selected == -1, "pre-rerank prediction row delivered over pipe");
        let waits_before = probe::ENTER_WAITS.load(Ordering::SeqCst);
        match a.call(&ClientMsg::Pick { ctx, index: 0 }) {
            ServerMsg::Out(o) => check(o.ran && !o.core_error && o.handled && proto::out_ok(&o), "T_PICK succeeds without waiting for RR GATE"),
            _ => fail("T_PICK under RR GATE did not return Out"),
        }
        check(probe::ENTER_WAITS.load(Ordering::SeqCst) == waits_before, "T_PICK over pipe NEVER calls catch_up");
    }

    a.send(&ClientMsg::Release { ctx });
    let until = Instant::now() + Duration::from_secs(10);
    while !probe::idle() || !probe::pred_idle() {
        if Instant::now() > until {
            fail("timed out draining background threads after pipe prediction test");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// WIN-W2 §3.1: `page_keys_open(&out)` is false on BOTH passive and entered vertical prediction rows (`candidate_vertical == 2`),
/// so `PageUp`/`PageDown` (`VK_PRIOR`/`VK_NEXT`) are never mapped/eaten, while prediction navigation/selection keys still match the core.
#[test]
fn prediction_may_eat_and_page_keys_match_the_core() {
    use crate::keys::{map_key, may_eat, page_keys_open, Mods};

    let core = Direct::with_prediction(0, true);
    core.reset();
    let _ = core.key(chr('s'));
    let _ = core.key(chr('u'));
    let mut passive = core.key(chr('3'));
    if let Some(Some(settled)) = core.settle_pred() {
        passive = settled;
    }
    check(passive.selected == -1 && passive.vertical == 2 && !passive.candidates.is_empty(), "Direct yields passive vertical prediction row");

    let mut passive_out = out_of(&passive);
    passive_out.candidate_selected = passive.selected;
    passive_out.candidate_vertical = passive.vertical;
    passive_out.candidate_first = passive.first;
    passive_out.candidate_total = passive.total;
    passive_out.candidates = passive.candidates.clone();
    check(!page_keys_open(&passive_out), "page_keys_open is false on passive prediction row");

    let tab_key = parse_keys("tab")[0];
    let entered = core.key(tab_key);
    check(entered.selected == 0 && entered.vertical == 2 && !entered.candidates.is_empty(), "Tab yields entered vertical prediction row");
    let mut entered_out = out_of(&entered);
    entered_out.candidate_selected = entered.selected;
    entered_out.candidate_vertical = entered.vertical;
    entered_out.candidate_first = entered.first;
    entered_out.candidate_total = entered.total;
    entered_out.candidates = entered.candidates.clone();
    check(!page_keys_open(&entered_out), "page_keys_open MUST stay false on entered vertical prediction row (vertical == 2 != 1)");

    let plain = Mods::default();
    let p_open = page_keys_open(&entered_out);
    check(map_key(0x21, plain, p_open).is_none(), "VK_PRIOR (PageUp) never mapped on entered vertical prediction row");
    check(map_key(0x22, plain, p_open).is_none(), "VK_NEXT (PageDown) never mapped on entered vertical prediction row");

    // Digits 1..=9, Tab, arrows, Enter, Esc: check on fresh passive & entered prediction rows that core-handled keys satisfy `may_eat`.
    let cfg = shanjie_win_proto::ClientConfig { key_scheme: 0, prediction: true, ..shanjie_win_proto::ClientConfig::default() };
    for key_vk in [0x09u32, 0x0D, 0x1B, 0x25, 0x26, 0x27, 0x28, 0x31, 0x32, 0x39] {
        let k = map_key(key_vk, plain, p_open).need("non-page key maps");
        check(may_eat(&cfg, true, entered.selected >= 0, k), &format!("vk {key_vk:#x} satisfies may_eat on entered prediction row"));
    }
    check(core.key(kind(ESC)).selected == -1, "Esc returns entered row to passive");
    check(may_eat(&cfg, true, false, tab_key) && core.key(tab_key).selected == 0, "Tab enters from passive and may_eat agrees");
}

/// WIN-W8 §3.1 (W8-05): `T_PAGE` with invalid `delta ∈ {-128, -2, 0, 2, 127}` is dropped by BOTH
/// `HostSession::accept` AND the real pipe server (disconnecting silently with no answer).
#[test]
fn t_page_invalid_deltas_dropped_by_session_and_pipe() {
    use shanjie_win_proto::{Accept, HostSession};

    let hello_frame = proto::encode_client(1, &ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: vec![] }).need("encode hello");
    for bad_delta in [-128i8, -2, 0, 2, 127] {
        // Hand-craft a raw T_PAGE frame with `bad_delta`: header (16) + ctx (8) + delta (1) = 25 bytes.
        let mut raw = Vec::with_capacity(25);
        raw.extend_from_slice(&25u32.to_le_bytes());
        raw.extend_from_slice(&proto::PROTO.to_le_bytes());
        raw.extend_from_slice(&proto::T_PAGE.to_le_bytes());
        raw.extend_from_slice(&2u64.to_le_bytes());
        raw.extend_from_slice(&1u64.to_le_bytes());
        raw.push(bad_delta as u8);

        // 1. Unit check against `HostSession::accept`.
        let mut sess = HostSession::default();
        check(matches!(sess.accept(&hello_frame), Accept::Msg(1, ClientMsg::Hello { .. })), "session accepts Hello");
        check(matches!(sess.accept(&raw), Accept::Drop), &format!("HostSession::accept drops T_PAGE delta={bad_delta}"));

        // 2. Real pipe check: server drops connection silently without sending a reply.
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let c = Client::welcomed();
        c.pipe.write_all(&raw, deadline()).need("write invalid T_PAGE frame");
        check(
            c.pipe.read_frame(Some(Instant::now() + Duration::from_secs(3))).is_err(),
            &format!("pipe server disconnects silently on invalid T_PAGE delta={bad_delta}"),
        );
        drop(c);
        quiet();
    }
}

/// WIN-W8 §3.1: `CandidateVertical` cold start, hot reload, `ShanjieShared` background rebuild,
/// and `shanjie_engine_set_vertical_expand(1)` 3-column output (`candidate_columns == 3`).
#[test]
fn candidate_vertical_cold_hot_reload_and_shared_rebuild_and_vertical_expand() {
    use shanjie_win_proto::settings::Settings;

    // 1. Cold start horizontal (`candidate_vertical = false`).
    let mut s_horiz = Settings::default();
    s_horiz.key_scheme = 0;
    s_horiz.rerank = false;
    s_horiz.prediction = false;
    s_horiz.candidate_vertical = false;
    let d_horiz = Direct::with_settings(&s_horiz);
    for c in ['s', 'u', '3'] {
        d_horiz.key(chr(c));
    }
    let hw = d_horiz.key(kind(DOWN));
    check(hw.selected == 0 && hw.vertical == 0 && hw.columns == 0 && hw.total > 9, "cold start horizontal opens candidate_vertical == 0");

    // 2. Cold start vertical + key_scheme 1 => Tab expands into 3x9 (`candidate_columns == 3`).
    let mut s_vert = Settings::default();
    s_vert.key_scheme = 1;
    s_vert.rerank = false;
    s_vert.prediction = false;
    s_vert.candidate_vertical = true;
    let d_vert = Direct::with_settings(&s_vert);
    for c in ['s', 'u', '3'] {
        d_vert.key(chr(c));
    }
    let vw = d_vert.key(kind(DOWN));
    check(vw.selected == 0 && vw.vertical == 1 && vw.columns == 0 && vw.total > 9, "cold start vertical opens candidate_vertical == 1");
    let v_exp = d_vert.key(parse_keys("tab")[0]);
    check(v_exp.selected == 0 && v_exp.vertical == 1 && v_exp.columns == 3 && v_exp.candidates.len() == (vw.total as usize).min(27), "vertical_expand(1) produces 3x9 columns");

    // 3. `ShanjieShared` background rebuild preserves `CandidateVertical` (both 0 and 1) AND `vertical_expand(1)`.
    // SAFETY: `d_vert.0` is a live engine owned exclusively by this test.
    let shared = unsafe { engine::share(d_vert.0) }.need("share handle from engine");
    let rebuilt_h = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &s_horiz).need("rebuild horizontal from shared");
    let rebuilt_v = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &s_vert).need("rebuild vertical from shared");
    // SAFETY: uniquely owned engines wrapped in `Direct` for convenient driving; `EngineBox` raw handle is transferred via `into_raw`-equivalent check below.
    {
        let mut o: *mut ShanjieOutput = ptr::null_mut();
        for k in [chr('s'), chr('u'), chr('3'), kind(DOWN)] {
            // SAFETY: live rebuilt engine on this thread.
            let rc = unsafe { core_ffi::shanjie_engine_key(rebuilt_h.as_ptr(), ShanjieKey { kind: k.kind, ch: k.ch, modifiers: k.modifiers }, &mut o) };
            check(rc == 0 && !o.is_null(), "rebuilt horizontal accepts key");
            if k.kind == DOWN {
                // SAFETY: live output before free.
                let (v, cols) = unsafe { ((*o).candidate_vertical, (*o).candidate_columns) };
                check(v == 0 && cols == 0, "ShanjieShared rebuild respects candidate_vertical = false");
            }
            // SAFETY: freed once.
            unsafe { core_ffi::shanjie_output_free(o) };
            o = ptr::null_mut();
        }
        for k in [chr('s'), chr('u'), chr('3'), kind(DOWN), parse_keys("tab")[0]] {
            // SAFETY: live rebuilt engine on this thread.
            let rc = unsafe { core_ffi::shanjie_engine_key(rebuilt_v.as_ptr(), ShanjieKey { kind: k.kind, ch: k.ch, modifiers: k.modifiers }, &mut o) };
            check(rc == 0 && !o.is_null(), "rebuilt vertical accepts key");
            if k.kind == 13 {
                // SAFETY: live output before free.
                let (v, cols) = unsafe { ((*o).candidate_vertical, (*o).candidate_columns) };
                check(v == 1 && cols == 3, "ShanjieShared rebuild enables vertical_expand(1) -> 3 columns");
            }
            // SAFETY: freed once.
            unsafe { core_ffi::shanjie_output_free(o) };
            o = ptr::null_mut();
        }
    }
    drop(rebuilt_h);
    drop(rebuilt_v);
    drop(shared);

    // 4. Hot reload `CandidateVertical` over the live host server.
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreHostBaseline;
    installed();
    quiet();

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = false;
    cfg.candidate_vertical = false;
    engine::apply_settings_in_place(&cfg);
    check(!engine::client_config().candidate_vertical, "ClientConfig reflects CandidateVertical=0");

    let mut a = Client::welcomed();
    let ctx = 41;
    for c in ['s', 'u', '3'] {
        a.key(ctx, c);
    }
    let o_h = a.keyk(ctx, kind(DOWN));
    check(o_h.candidate_selected == 0 && o_h.candidate_vertical == 0, "hot reload CandidateVertical=0 opens horizontal window");
    a.keyk(ctx, kind(ESC));

    cfg.candidate_vertical = true;
    engine::apply_settings_in_place(&cfg);
    check(engine::client_config().candidate_vertical, "ClientConfig reflects CandidateVertical=1");
    let o_v = a.keyk(ctx, kind(DOWN));
    check(o_v.candidate_selected == 0 && o_v.candidate_vertical == 1, "hot reload CandidateVertical=1 opens vertical window");
    a.send(&ClientMsg::Release { ctx });
    drop(a);
    quiet();
}

/// WIN-W8 §3.1: `active_span_utf16_start` and `active_span_utf16_len` are forwarded on key outputs,
/// follow cursor movement, and are forwarded on rerank `PollResult::Snapshot`.
#[test]
fn active_span_utf16_forwarded_on_keys_and_rerank_snapshot() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreHostBaseline;
    server_name();
    quiet();

    let mut a = Client::welcomed();
    let ctx = 42;
    let shown = parse_keys(RERANK_SENTENCE).into_iter().map(|k| a.keyk(ctx, k)).last().need("keys");
    check(shown.pending, "rerank sentence leaves pending job");
    check(
        shown.active_span_utf16_len > 0 && (shown.active_span_utf16_start as usize + shown.active_span_utf16_len as usize) <= shown.preedit.len(),
        "key Out forwards valid non-empty active_span_utf16_*",
    );

    // Wait for rerank snapshot and verify active_span_utf16_* is forwarded on snapshot too.
    let until = Instant::now() + Duration::from_secs(30);
    let snap = loop {
        match a.poll(ctx, 0).1 {
            Polled { what: PollResult::Snapshot { out, .. }, .. } => break out,
            Polled { what: PollResult::Running, .. } if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => fail("poll did not deliver rerank snapshot"),
        }
    };
    check(
        proto::snapshot_ok(&snap)
            && snap.active_span_utf16_len > 0
            && (snap.active_span_utf16_start as usize + snap.active_span_utf16_len as usize) <= snap.preedit.len(),
        "rerank snapshot forwards valid non-empty active_span_utf16_*",
    );

    // Moving cursor left moves active_span_utf16_start toward the start of the composition.
    let start_end = snap.active_span_utf16_start;
    let left_key = parse_keys("left")[0];
    let mut moved_span = false;
    for _ in 0..snap.preedit.len() {
        let o = a.keyk(ctx, left_key);
        check(
            o.active_span_utf16_len > 0 && (o.active_span_utf16_start as usize + o.active_span_utf16_len as usize) <= o.preedit.len(),
            "active_span stays within preedit while moving cursor",
        );
        if o.active_span_utf16_start < start_end {
            moved_span = true;
            break;
        }
    }
    check(moved_span, "active_span_utf16_start tracks cursor movement left across words");
    a.send(&ClientMsg::Release { ctx });
    drop(a);
    quiet();
}

/// WIN-W8 §3.1 (W8-05): `T_PAGE` dispatched via `server.rs` -> `engine::page` across all 4 geometries
/// (vertical 1x9, vertical 3x9, horizontal 1x9, horizontal 5x9), dual-connection isolation for `T_PICK` and `T_PAGE`,
/// closed/out-of-range calls never resetting the engine, and `free == take` balance.
#[test]
fn t_page_four_geometries_isolation_and_no_reset_over_pipe() {
    use engine::probe;
    use shanjie_win_proto::settings::Settings;
    use std::sync::atomic::Ordering;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreHostBaseline;
    installed();
    quiet();
    let drain_start = Instant::now() + Duration::from_secs(10);
    while !probe::idle() || !probe::pred_idle() {
        if Instant::now() > drain_start {
            fail("timed out draining background threads before W8 T_PAGE test");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let rr_takes0 = probe::TAKES.load(Ordering::SeqCst);
    let rr_frees0 = probe::FREES.load(Ordering::SeqCst);
    let pred_takes0 = probe::PRED_TAKES.load(Ordering::SeqCst);
    let pred_frees0 = probe::PRED_FREES.load(Ordering::SeqCst);

    let mut cfg = Settings::default();
    cfg.key_scheme = 1;
    cfg.rerank = true;
    cfg.prediction = false;
    cfg.candidate_vertical = true;
    engine::apply_settings_in_place(&cfg);

    let mut a = Client::welcomed();
    let mut b = Client::welcomed();
    let ctx = 43;

    let page_call = |c: &mut Client, ctx: u64, delta: i8| -> Out {
        match c.call(&ClientMsg::Page { ctx, delta }) {
            ServerMsg::Out(o) => {
                check(o.ran && proto::out_ok(&o), "T_PAGE returns valid Out");
                o
            }
            _ => fail("T_PAGE did not return Out"),
        }
    };

    // Compose ㄧˋ (236 candidates, > 45 so all 4 geometries have multiple pages) and open vertical 1x9.
    for c in ['u', '4'] {
        a.key(ctx, c);
    }
    let v1 = a.keyk(ctx, kind(DOWN));
    check(v1.candidate_vertical == 1 && v1.candidate_columns == 0 && v1.candidate_first == 0 && v1.candidate_total > 45, "vertical 1x9 open with >45 candidates");

    // 1. Vertical 1x9 T_PAGE (+1 -> first 9, -1 -> first 0).
    let v1_next = page_call(&mut a, ctx, 1);
    check(!v1_next.core_error && v1_next.handled && v1_next.candidate_vertical == 1 && v1_next.candidate_columns == 0 && v1_next.candidate_first == 9, "vertical 1x9 T_PAGE +1");
    let v1_prev = page_call(&mut a, ctx, -1);
    check(!v1_prev.core_error && v1_prev.handled && v1_prev.candidate_first == 0, "vertical 1x9 T_PAGE -1");

    // Dual-connection isolation: non-owner B sends T_PAGE and T_PICK with A's ctx -> fixed empty Out, A untouched!
    let expected_gen = engine::config_gen();
    for msg in [ClientMsg::Page { ctx, delta: 1 }, ClientMsg::Page { ctx, delta: -1 }, ClientMsg::Pick { ctx, index: 0 }] {
        match b.call(&msg) {
            ServerMsg::Out(o) => check(
                o.config_gen == expected_gen
                    && o.ran
                    && o.core_error
                    && o.took_over
                    && !o.handled
                    && !o.pending
                    && !o.pred_pending
                    && o.candidate_selected == -1
                    && o.commit.is_empty()
                    && o.preedit.is_empty()
                    && o.candidates.is_empty(),
                "non-owner T_PAGE/T_PICK gets fixed empty Out with took_over=true",
            ),
            _ => fail("non-owner T_PAGE/T_PICK did not return Out"),
        }
    }
    // Verify A still owns engine at exact same page (first == 0) and composition.
    let v1_still = page_call(&mut a, ctx, 1);
    check(!v1_still.took_over && !v1_still.core_error && v1_still.handled && v1_still.candidate_first == 9, "A still owns engine and page state after B's T_PAGE/T_PICK");
    let _ = page_call(&mut a, ctx, -1);

    // 2. Vertical 3x9 expand (Tab) + T_PAGE (+1 -> first 27, -1 -> first 0).
    let v3 = a.keyk(ctx, parse_keys("tab")[0]);
    check(v3.candidate_vertical == 1 && v3.candidate_columns == 3 && v3.candidate_first == 0 && v3.candidates.len() == 27, "vertical 3x9 expanded");
    let v3_next = page_call(&mut a, ctx, 1);
    check(!v3_next.core_error && v3_next.handled && v3_next.candidate_columns == 3 && v3_next.candidate_first == 27, "vertical 3x9 T_PAGE +1 -> first 27");
    let v3_prev = page_call(&mut a, ctx, -1);
    check(!v3_prev.core_error && v3_prev.handled && v3_prev.candidate_columns == 3 && v3_prev.candidate_first == 0, "vertical 3x9 T_PAGE -1 -> first 0");

    // Out-of-range T_PICK(u32::MAX) while open returns core_error, handled=false and NEVER resets engine.
    match a.call(&ClientMsg::Pick { ctx, index: u32::MAX }) {
        ServerMsg::Out(o) => check(o.ran && o.core_error && !o.took_over && !o.handled, "T_PICK(u32::MAX) fails without resetting"),
        _ => fail("T_PICK(u32::MAX) did not return Out"),
    }
    let after_bad_pick = page_call(&mut a, ctx, 1);
    check(!after_bad_pick.core_error && after_bad_pick.handled && after_bad_pick.candidate_columns == 3 && after_bad_pick.candidate_first == 27, "window still open after T_PICK(u32::MAX)");

    // Close window -> T_PAGE on closed window returns handled=false and NEVER resets composition.
    let closed = a.keyk(ctx, kind(ESC));
    check(closed.candidate_selected == -1 && !closed.preedit.is_empty(), "Esc closes window");
    let page_closed = page_call(&mut a, ctx, 1);
    check(!page_closed.core_error && !page_closed.handled && page_closed.preedit == closed.preedit, "T_PAGE on closed window leaves composition untouched");

    // 3. Switch to horizontal (`CandidateVertical = 0`), open horizontal 1x9 and expand to 5x9 (Down).
    cfg.candidate_vertical = false;
    engine::apply_settings_in_place(&cfg);
    let h1 = a.keyk(ctx, kind(DOWN));
    check(h1.candidate_vertical == 0 && h1.candidate_columns == 0 && h1.candidate_first == 0 && h1.candidate_total > 27, "horizontal 1x9 open");
    let h1_next = page_call(&mut a, ctx, 1);
    check(!h1_next.core_error && h1_next.handled && h1_next.candidate_vertical == 0 && h1_next.candidate_columns == 0 && h1_next.candidate_first == 9, "horizontal 1x9 T_PAGE +1");
    let h1_prev = page_call(&mut a, ctx, -1);
    check(!h1_prev.core_error && h1_prev.handled && h1_prev.candidate_first == 0, "horizontal 1x9 T_PAGE -1");

    // 4. Horizontal 5x9 expand (Down in horizontal 1x9) + T_PAGE (+1 -> first 45, -1 -> first 0).
    let h5 = a.keyk(ctx, kind(DOWN));
    check(h5.candidate_vertical == 0 && h5.candidate_columns == 9 && h5.candidate_first == 0 && h5.candidates.len() == 45, "horizontal 5x9 expanded");
    let h5_next = page_call(&mut a, ctx, 1);
    check(!h5_next.core_error && h5_next.handled && h5_next.candidate_columns == 9 && h5_next.candidate_first == 45, "horizontal 5x9 T_PAGE +1 -> first 45");
    let h5_prev = page_call(&mut a, ctx, -1);
    check(!h5_prev.core_error && h5_prev.handled && h5_prev.candidate_columns == 9 && h5_prev.candidate_first == 0, "horizontal 5x9 T_PAGE -1 -> first 0");

    a.send(&ClientMsg::Release { ctx });
    drop(a);
    drop(b);
    quiet();
    let until = Instant::now() + Duration::from_secs(10);
    while !probe::idle()
        || !probe::pred_idle()
        || (probe::FREES.load(Ordering::SeqCst) - rr_frees0) != (probe::TAKES.load(Ordering::SeqCst) - rr_takes0)
        || (probe::PRED_FREES.load(Ordering::SeqCst) - pred_frees0) != (probe::PRED_TAKES.load(Ordering::SeqCst) - pred_takes0)
    {
        if Instant::now() > until {
            fail(&format!(
                "timed out draining background threads after W8 T_PAGE test (idle={}, pred_idle={}, rr={}/{}, pred={}/{})",
                probe::idle(),
                probe::pred_idle(),
                probe::FREES.load(Ordering::SeqCst) - rr_frees0,
                probe::TAKES.load(Ordering::SeqCst) - rr_takes0,
                probe::PRED_FREES.load(Ordering::SeqCst) - pred_frees0,
                probe::PRED_TAKES.load(Ordering::SeqCst) - pred_takes0,
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    check(probe::FREES.load(Ordering::SeqCst) - rr_frees0 == probe::TAKES.load(Ordering::SeqCst) - rr_takes0, "rerank free == take");
    check(probe::PRED_FREES.load(Ordering::SeqCst) - pred_frees0 == probe::PRED_TAKES.load(Ordering::SeqCst) - pred_takes0, "pred free == take");
}

/// WIN-W5 §3.1: real named-pipe end-to-end verification of `Hello.app_id` profile routing,
/// live `AppProfiles` hot-reload on an open connection, and OS-token-gated `Key.left_context`.
#[test]
fn pipe_hello_app_id_live_profile_reload_and_token_gated_left_context() {
    use crate::profile;
    use crate::testkit::restore_test_baseline;
    use shanjie_win_proto::settings::Settings;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = false; // ROW131 chat (本市) vs formal (本是) is an n-gram profile contrast.
    cfg.prediction = false;
    cfg.profile_mode = 0;
    engine::apply_settings_in_place(&cfg);

    let mut c_notepad = Client::welcomed_as("notepad.exe");
    let mut c_discord = Client::welcomed_as("discord.exe");

    let send_seq = |c: &mut Client, ctx: u64, keys: &str, first_left: &[u16]| -> Vec<u16> {
        let ks = parse_keys(keys);
        let mut pending = false;
        for (idx, k) in ks.into_iter().enumerate() {
            let left_context = if idx == 0 { first_left.to_vec() } else { Vec::new() };
            let m = c.call(&ClientMsg::Key { ctx, key: k, allow_learning: false, left_context });
            match m {
                ServerMsg::Out(o) => {
                    check(o.ran && !o.core_error && proto::out_ok(&o), "pipe key Out valid");
                    pending = o.pending;
                }
                _ => fail("pipe key did not return Out"),
            }
        }
        if pending {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                let (_, p) = c.poll(ctx, 0);
                match p.what {
                    PollResult::Running if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
                    _ => break,
                }
            }
        }
        match c.call(&ClientMsg::Key { ctx, key: kind(ENTER), allow_learning: false, left_context: Vec::new() }) {
            ServerMsg::Out(o) => o.commit,
            _ => fail("pipe Enter did not return Out"),
        }
    };

    const ROW131: &str = "1 p 3 g 4 v u 8 4 5 . space n 0 space c j o 4 u . 3 2 8 4 m 3";
    check(send_seq(&mut c_notepad, 1, ROW131, &[]) == w("本是下週三會有大雨"), "pipe notepad.exe defaults to formal");
    check(send_seq(&mut c_discord, 2, ROW131, &[]) == w("本市下週三會有大雨"), "pipe discord.exe defaults to chat");

    // Hot-reload AppProfiles on the ALREADY-OPEN `c_notepad` pipe connection -> immediately flips to chat!
    cfg.app_profiles.insert("notepad.exe".to_owned(), 0);
    engine::apply_settings_in_place(&cfg);
    check(send_seq(&mut c_notepad, 1, ROW131, &[]) == w("本市下週三會有大雨"), "open pipe notepad.exe flips to chat after AppProfiles reload");

    // Key 1 carries left_context over real pipe; Keys 2..N carry empty left_context.
    // Result follows the real process token's F1/F2 gate (plain Medium -> 嚐嚐看; elevated/non-Medium runner -> 常常看).
    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    const ROW108: &str = "s u 3 u l 4 1 j 6 u l 4 t ; 6 t ; 6 d 0 4";
    let me = token::process_facts().need("own token");
    let expected = if profile::token_allows_left_context(me.elevated, me.integrity, me.app_container.is_some(), me.restricted) {
        w("你要不要嚐嚐看")
    } else {
        w("你要不要常常看")
    };
    let got = send_seq(&mut c_discord, 2, ROW108, &w("這間店的蛋糕很好吃"));
    check(got == expected, "pipe left_context follows real OS token policy");

    drop(c_notepad);
    drop(c_discord);
    quiet();
    let drain_until = Instant::now() + Duration::from_secs(10);
    while !engine::probe::idle() || !engine::probe::pred_idle() {
        check(Instant::now() < drain_until, "background rerank/pred threads drain after W5 pipe test");
        std::thread::sleep(Duration::from_millis(5));
    }
    restore_test_baseline();
}

// ---- WIN-W4 learning tests (F2, F3, F4, F6, F7, F9, F11, F12) ----

/// Installs a fresh test engine (scheme 0, rerank on, prediction off) with `learning_dir` opened, returning the `ShanjieShared` handle.
fn install_test_engine_with_learning(learning_dir: &std::path::Path) -> engine::SharedHandle {
    let mut s = shanjie_win_proto::settings::Settings::default();
    s.key_scheme = 0;
    s.rerank = true;
    s.prediction = false;
    let e = engine::load_with_settings(crate::testkit::repo_root(), &s).need("load engine");
    // SAFETY: `e` is live and not yet shared.
    let shared = unsafe { engine::share(e) }.need("share engine");
    // SAFETY: `e` is unexposed.
    let cdir = unsafe { engine::open_learning_raw(e, learning_dir) }.need("open learning dir");
    engine::install_with_learning(e, &s, Some(cdir));
    shared
}

/// Restores the shared test server's default no-store engine (scheme 0, rerank on, prediction off) so earlier tests stay isolated,
/// draining background rerank/pred workers and releasing any `LearnStore` directory handle before temp dir cleanup.
fn restore_no_learning_test_engine() {
    let drain_until = Instant::now() + Duration::from_secs(10);
    while !engine::probe::idle() || !engine::probe::pred_idle() {
        check(Instant::now() < drain_until, "background rerank/pred threads drain before baseline restore");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut s = shanjie_win_proto::settings::Settings::default();
    s.key_scheme = 0;
    s.rerank = true;
    s.prediction = false;
    let e = engine::load_with_settings(crate::testkit::repo_root(), &s).need("reload baseline engine");
    engine::install_with_settings(e, &s);
}

fn eng_key(me: engine::Owner, k: Key, auth: engine::LearnAuth) -> Out {
    match engine::key_with_auth(me, k, auth) {
        engine::Answer::Out(o) => {
            check(o.ran && !o.core_error && proto::out_ok(&o), "usable Out");
            o
        }
        engine::Answer::Busy => fail("engine busy"),
        engine::Answer::NotReady => fail("engine not ready"),
    }
}

/// Teaches a 2-character new word (`#` record) by typing two syllables whose combined reading has no lexicon word
/// (`ㄆㄥˊ ㄏㄨㄛˇ`: `q / 6 c j i 3`), opening the candidate window on the second character, picking candidate #2,
/// and committing with Enter. Returns the committed 2-char word.
fn teach_newword(owner: engine::Owner, auth: engine::LearnAuth) -> Vec<u16> {
    // `q / 6` = ㄆㄥˊ, `c j i 3` = ㄏㄨㄛˇ (no 2-char lexicon word under ㄆㄥˊ-ㄏㄨㄛˇ).
    for k in parse_keys("q / 6 c j i 3") {
        eng_key(owner, k, auth);
    }
    let w_open = eng_key(owner, kind(SPACE), auth);
    check(w_open.candidate_selected >= 0 && w_open.candidates.len() >= 2, "candidate window opens with >=2 choices");
    eng_key(owner, chr('2'), auth);
    let committed = eng_key(owner, kind(ENTER), auth);
    check(!committed.commit.is_empty(), "Enter commits taught word");
    committed.commit
}

/// WIN-W4 §3.1 (F2, F3, F6, F7):
/// - Plain Medium (`write: true, read: true`) teaches a `#` new word persisted to `learning.tsv`.
/// - Low/AC/Restricted (`write: false, read: false`) CANNOT see the `#` new word in preedit/candidates (F6).
/// - Forged `MOD_COMMAND+Backspace` cannot forget the learned word (F2).
/// - Elevated (`write: false, read: true`) sees the learned word, but its re-pick does NOT write to `learning.tsv` (F7).
/// - `clear_learning()` drops memory and deletes `learning.tsv` (F3).
#[test]
fn learning_auth_isolation_modifier_strip_and_clear() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-w4-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _shared = install_test_engine_with_learning(&dir);
    check(!engine::probe::learning_unavailable(), "learning is available after open");

    let med = engine::Owner { conn: 9001, ctx: 1 };
    let low = engine::Owner { conn: 9002, ctx: 1 };
    let elev = engine::Owner { conn: 9003, ctx: 1 };
    let auth_med = engine::LearnAuth { write: true, read: true };
    let auth_low = engine::LearnAuth { write: false, read: false };
    let auth_elev = engine::LearnAuth { write: false, read: true };

    // 1. Plain Medium teaches a `#` new word and persists it to `learning.tsv`.
    let taught = teach_newword(med, auth_med);
    let tsv_path = dir.join("learning.tsv");
    let raw_before = std::fs::read_to_string(&tsv_path).need("learning.tsv exists after Medium commit");
    check(raw_before.contains("\n#\t"), "learning.tsv persisted a `#` new-word record");

    // 2. Medium re-typing the same syllables sees the learned `#` new word immediately.
    let med_pre = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(med, k, auth_med)).last().need("med keys");
    check(med_pre.preedit == taught, "Medium sees taught new word");
    eng_key(med, kind(ESC), auth_med);

    // 3. F6: Low/AC/Restricted (`read: false`) must NOT see the learned `#` new word in preedit or candidates.
    let low_pre = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(low, k, auth_low)).last().need("low keys");
    check(low_pre.preedit != taught, "Low/AC/Restricted preedit does not leak learned `#` new word");
    let low_win = eng_key(low, kind(SPACE), auth_low);
    check(!low_win.candidates.contains(&taught), "Low/AC/Restricted candidate list does not leak learned `#` new word");
    // F2: Forged MOD_COMMAND + Backspace while candidate window is open must be stripped and NOT forget anything.
    const MOD_COMMAND: u32 = 1 << 3;
    eng_key(low, Key { kind: 4, ch: 0, modifiers: MOD_COMMAND }, auth_low);
    eng_key(low, kind(ESC), auth_low);

    // Confirm Medium still sees the taught word (forged MOD_COMMAND+Backspace had zero effect).
    let med_after_cmd = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(med, k, auth_med)).last().need("med keys after forged cmd");
    check(med_after_cmd.preedit == taught, "forged MOD_COMMAND+Backspace did not forget learned word");
    // Also try forged MOD_COMMAND+Backspace from Medium itself with window open on the learned word: must still be stripped!
    eng_key(med, kind(SPACE), auth_med);
    eng_key(med, Key { kind: 4, ch: 0, modifiers: MOD_COMMAND }, auth_med);
    eng_key(med, kind(ESC), auth_med);
    let med_still = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(med, k, auth_med)).last().need("med keys still");
    check(med_still.preedit == taught, "MOD_COMMAND is stripped by host allowlist on all connections");
    eng_key(med, kind(ESC), auth_med);

    // 4. F7: Elevated (`write: false, read: true`) sees the learned word, but re-picking and committing does NOT modify `learning.tsv`.
    let elev_pre = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(elev, k, auth_elev)).last().need("elev keys");
    check(elev_pre.preedit == taught, "Elevated may read learned word");
    let elev_win = eng_key(elev, kind(SPACE), auth_elev);
    if elev_win.candidates.len() >= 3 {
        eng_key(elev, chr('3'), auth_elev);
    }
    eng_key(elev, kind(ENTER), auth_elev);
    let raw_after_elev = std::fs::read_to_string(&tsv_path).need("learning.tsv readable after Elevated");
    check(raw_after_elev == raw_before, "Elevated commit must not write to learning.tsv");

    // 5. F3: `clear_learning()` clears memory and deletes `learning.tsv`.
    check(engine::clear_learning(), "clear_learning returns true");
    check(!tsv_path.exists(), "learning.tsv removed by clear_learning");
    let med_cleared = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(med, k, auth_med)).last().need("med after clear");
    check(med_cleared.preedit != taught, "cleared memory no longer predicts forgotten new word");
    eng_key(med, kind(ESC), auth_med);

    engine::release(med);
    engine::release(low);
    engine::release(elev);
    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}

/// WIN-W4 §3.1 (F3, F6): real pipe client impersonating a Restricted token (`CreateRestrictedToken` +
/// `ImpersonateLoggedOnUser`) is disconnected without reply on `T_CLEAR_LEARNING` and denied learning reads/writes.
#[test]
fn restricted_token_pipe_client_refused_clear_learning_and_learning_read() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        CreateRestrictedToken, ImpersonateLoggedOnUser, RevertToSelf, CREATE_RESTRICTED_TOKEN_FLAGS, PSID, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let pipe_w = server_name().to_vec();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-w4-restr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _shared = install_test_engine_with_learning(&dir);

    let med = engine::Owner { conn: 9101, ctx: 1 };
    let taught = teach_newword(med, engine::LearnAuth { write: true, read: true });
    engine::release(med);

    let me = token::process_facts().need("own token");
    let user_sid = me.user.clone();
    let taught_clone = taught.clone();

    // Run restricted client on a dedicated thread so impersonation never leaks onto the test runner thread.
    let handle = std::thread::spawn(move || {
        let mut proc_tok = HANDLE::default();
        // SAFETY: current process token, closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY, &mut proc_tok) }.need("OpenProcessToken");
        let restrict_sids = [SID_AND_ATTRIBUTES { Sid: PSID(user_sid.as_ptr() as *mut _), Attributes: 0 }];
        let mut rtok = HANDLE::default();
        // SAFETY: valid token and SID array; `rtok` closed below.
        let made = unsafe { CreateRestrictedToken(proc_tok, CREATE_RESTRICTED_TOKEN_FLAGS(0), None, None, Some(&restrict_sids), &mut rtok) };
        // SAFETY: opened above.
        unsafe {
            let _ = CloseHandle(proc_tok);
        }
        made.need("CreateRestrictedToken");

        // SAFETY: impersonate restricted token strictly for opening the named pipe.
        unsafe { ImpersonateLoggedOnUser(rtok) }.need("ImpersonateLoggedOnUser");
        let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        // SAFETY: NUL-terminated pipe name.
        let h = unsafe { CreateFileW(PCWSTR(pipe_w.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("restricted pipe open");
        // SAFETY: revert immediately after pipe open (the server captured the client token at open/impersonate).
        unsafe {
            let _ = RevertToSelf();
            let _ = CloseHandle(rtok);
        }

        let mut c = Client { pipe: Pipe::new(h).need("event"), seq: 0 };
        let wmsg = c.call(&ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: vec![] });
        check(matches!(wmsg, ServerMsg::Welcome { .. }), "restricted client gets Welcome");

        // 1. Even if client sends `allow_learning: true`, host forces read=0 and write=0.
        let mut last_pre = Vec::new();
        for k in parse_keys("q / 6 c j i 3") {
            match c.call(&ClientMsg::Key { ctx: 55, key: k, allow_learning: true, left_context: vec![] }) {
                ServerMsg::Out(o) => last_pre = o.preedit,
                _ => fail("expected Out for restricted key"),
            }
        }
        check(last_pre != taught_clone, "restricted pipe client cannot read learned `#` new word");

        // 2. Sending `T_CLEAR_LEARNING` disconnects immediately without any reply (F3).
        c.send(&ClientMsg::ClearLearning);
        check(c.pipe.read_frame(Some(Instant::now() + Duration::from_secs(3))).is_err(), "restricted pipe client disconnected on ClearLearning");
    });
    handle.join().expect("restricted client thread");

    // Verify `learning.tsv` is completely intact after restricted client's ClearLearning attempt.
    check(dir.join("learning.tsv").exists(), "learning.tsv untouched after restricted ClearLearning");

    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}

/// WIN-W4 §3.1 (F4): during `catch_up()`'s 100 ms `SHARED` unlock window on a private Enter (`write: false`),
/// another thread flipping `set_learning(1)` cannot cause the pending pick to be learned on commit because
/// `key_with_auth` always re-applies `set_learning(auth.write)` AFTER `catch_up()` immediately before `send(e, k)`.
#[test]
fn catch_up_100ms_window_cannot_leak_private_enter_to_learning() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-w4-catchup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _shared = install_test_engine_with_learning(&dir);

    let a = engine::Owner { conn: 9201, ctx: 1 };
    let auth_priv = engine::LearnAuth { write: false, read: true };
    let auth_pub = engine::LearnAuth { write: true, read: true };

    // Hold the rerank worker at `GATE` so `a`'s Enter enters `catch_up()` and drops `SHARED` for ~100 ms.
    let gate = engine::probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    // Pick with `write: true` so the pick sits in pending learns; append `RERANK_SENTENCE` so a rerank job is guaranteed in-flight.
    for k in parse_keys("q / 6 c j i 3") {
        eng_key(a, k, auth_pub);
    }
    let w_open = eng_key(a, kind(SPACE), auth_pub);
    check(w_open.candidate_selected >= 0 && w_open.candidates.len() >= 2, "window open before catch_up test");
    eng_key(a, chr('2'), auth_pub);
    for k in parse_keys(RERANK_SENTENCE) {
        eng_key(a, k, auth_pub);
    }
    check(engine::probe::in_flight(a), "rerank job in flight before private Enter");

    let waits_before = engine::probe::ENTER_WAITS.load(std::sync::atomic::Ordering::SeqCst);
    // Commit arrives with `write: false`: MUST drop pending learns even if `set_learning(1)` is flipped during `catch_up()`.
    let t_enter = std::thread::spawn(move || eng_key(a, kind(ENTER), auth_priv));

    // Wait until `t_enter` has entered `catch_up()` and released `SHARED`.
    let deadline = Instant::now() + Duration::from_secs(3);
    while engine::probe::ENTER_WAITS.load(std::sync::atomic::Ordering::SeqCst) == waits_before {
        check(Instant::now() < deadline, "Enter entered catch_up()");
        std::thread::sleep(Duration::from_millis(2));
    }
    // Flip `set_learning(1)` while `SHARED` is released during the 100 ms `catch_up()` wait!
    engine::probe::force_set_learning(true);
    let out_enter = t_enter.join().expect("Enter thread");
    drop(gate);
    check(!out_enter.commit.is_empty(), "Enter committed the composition");

    let settle_until = Instant::now() + Duration::from_secs(5);
    while !engine::probe::idle() && Instant::now() < settle_until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let tsv = dir.join("learning.tsv");
    check(!tsv.exists(), "private Enter under catch_up race must never write learning.tsv");

    engine::release(a);
    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}

/// WIN-W4 §1.1 / §3.1: W1 `ShanjieShared` engine hot-swap preserves learning across BOTH
/// (1) immediate idle swap (`g.owner.is_none()`) and (2) deferred `pending_eng` swap (active composition),
/// and concurrent `key_with_auth` / `clear_learning` never observe an un-opened `new_eng`.
#[test]
fn hotswap_immediate_and_pending_preserve_learning_continuity() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-w4-swap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let shared = install_test_engine_with_learning(&dir);

    let owner = engine::Owner { conn: 9301, ctx: 1 };
    let auth = engine::LearnAuth { write: true, read: true };
    let taught = teach_newword(owner, auth);
    engine::release(owner);

    let mut next_settings = shanjie_win_proto::settings::Settings::default();
    next_settings.key_scheme = 0;
    next_settings.rerank = true;
    next_settings.prediction = false;
    next_settings.pack_it = false; // pack toggle triggers rebuild

    // Path 1: immediate swap while `g.owner.is_none()`.
    let gen0 = engine::probe::eng_gen();
    let rebuilt1 = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &next_settings).need("rebuild 1");
    engine::install_rebuilt(rebuilt1, &next_settings);
    check(engine::probe::eng_gen() == gen0 + 1, "immediate swap bumped eng_gen");
    check(!engine::probe::has_pending_eng(), "no pending_eng after immediate swap");
    check(!engine::probe::learning_unavailable(), "learning stays available after immediate swap");

    // Re-typing on the swapped-in engine immediately recalls `taught` from disk.
    let pre1 = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(owner, k, auth)).last().need("pre after immediate swap");
    check(pre1.preedit == taught, "immediate hot-swap preserved learned word");

    // Path 2: deferred swap via `pending_eng` while `owner` holds an active composition (`pre1` is still open!).
    next_settings.pack_it = true;
    let gen1 = engine::probe::eng_gen();
    let rebuilt2 = engine::rebuild_from_shared(&shared, crate::testkit::repo_root(), &next_settings).need("rebuild 2");
    engine::install_rebuilt(rebuilt2, &next_settings);
    check(engine::probe::eng_gen() == gen1, "active composition defers swap");
    check(engine::probe::has_pending_eng(), "rebuilt2 parked in pending_eng");

    // End the active composition (Esc) -> triggers `promote_pending` -> `swap_engine_locked` inside `SHARED`.
    eng_key(owner, kind(ESC), auth);
    check(!engine::probe::has_pending_eng(), "pending_eng promoted at composition end");
    check(engine::probe::eng_gen() == gen1 + 1, "deferred swap bumped eng_gen");
    check(!engine::probe::learning_unavailable(), "learning stays available after deferred pending_eng swap");

    // Verify new engine immediately recalls `taught` AND `clear_learning()` succeeds (`true`, proving learning_open completed before exposure).
    let pre2 = parse_keys("q / 6 c j i 3").into_iter().map(|k| eng_key(owner, k, auth)).last().need("pre after pending swap");
    check(pre2.preedit == taught, "deferred pending_eng swap preserved learned word");
    eng_key(owner, kind(ESC), auth);
    check(engine::clear_learning(), "clear_learning succeeds immediately after deferred swap");

    engine::release(owner);
    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}

/// WIN-W4 §1.2 / §3.1: `learning_status_flags` reports live `cannot_save` (bit1) when a full rewrite fails,
/// clears back to 0 after `clear_learning()`, and `proto::decode_server` rejects reserved high bits (`& !0x03 != 0`).
#[test]
fn learning_status_flags_reports_cannot_save_live_and_rejects_reserved_bits() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-w4-flags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _shared = install_test_engine_with_learning(&dir);
    check(engine::client_config().learning_status_flags == 0, "fresh opened store has flags == 0");

    // Place a directory obstacle at `learning.tsv.tmp` so full rewrite fails and sets core status bit0 (`cannot_save` = bit1 on wire).
    let obstacle = dir.join("learning.tsv.tmp");
    std::fs::create_dir_all(&obstacle).expect("create obstacle dir");
    let owner = engine::Owner { conn: 9401, ctx: 1 };
    let _ = teach_newword(owner, engine::LearnAuth { write: true, read: true });
    let cfg_err = engine::client_config();
    check(cfg_err.learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE, "failed full rewrite surfaces live LEARNING_STATUS_CANNOT_SAVE (bit1)");

    // Remove obstacle and clear -> bit1 clears back to 0.
    let _ = std::fs::remove_dir(&obstacle);
    check(engine::clear_learning(), "clear_learning succeeds after removing obstacle");
    check(engine::client_config().learning_status_flags == 0, "learning_status_flags returns to 0 after successful clear");

    // Verify wire decoder rejects any reserved bit in `learning_status_flags` (body offset 24 in PROTO 6).
    let mut cfg_frame = proto::encode_server(7, &ServerMsg::Config(engine::client_config())).need("encode Config");
    let flags_off = proto::HEADER_LEN + 24;
    for bad in [4u8, 8, 0x80, 0xFF] {
        cfg_frame[flags_off] = bad;
        check(proto::decode_server(&cfg_frame).is_none(), "reserved learning_status_flags bit rejected by decode_server");
    }

    engine::release(owner);
    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}

/// WIN-W3 §1.2 / §3.1: `T_SET_ASCII` over the pipe enforces owner isolation, forwards `english_run_utf16_start/len`,
/// records `ascii_on`/`ascii_off` in `diag` only when `DiagLog == 1`, never records `interrupted`, and `Shift+letter`
/// never writes any ascii diagnostic row.
#[test]
fn t_set_ascii_pipe_isolation_and_diag_hygiene() {
    use crate::diag;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    crate::testkit::restore_test_baseline();
    let mut st_on = shanjie_win_proto::settings::Settings::default();
    st_on.key_scheme = 0;
    st_on.rerank = true;
    engine::apply_settings_in_place(&st_on);
    diag::init(true);

    let mut a = Client::welcomed();
    let mut b = Client::welcomed();

    // 1. A types Shift+G (English run) -> english_run_utf16_start/len forwarded; ZERO ascii diag written!
    let o_sg = a.keyk(1, Key { kind: 1, ch: b'g' as u32, modifiers: 1 });
    check(o_sg.preedit == w("G") && o_sg.english_run_utf16_start == 0 && o_sg.english_run_utf16_len == 1, "Shift+G forwards english_run_utf16");
    let (_, _, diag0_u16) = diag::export();
    let diag0 = String::from_utf16_lossy(&diag0_u16);
    check(!diag0.contains("event=ascii") && !diag0.contains("interrupted"), "Shift+letter writes zero ascii diag rows");

    // 2. Non-owner B sends T_SET_ASCII -> core_error=true, took_over=true, handled=false; A's run stays intact; no ascii diag recorded.
    let ServerMsg::Out(b_denied) = b.call(&ClientMsg::SetAscii { ctx: 2, on: true }) else {
        fail("expected Out from SetAscii");
    };
    check(b_denied.ran && b_denied.core_error && b_denied.took_over && !b_denied.handled, "non-owner SetAscii returns non-destructive error");
    let (_, _, diag1_u16) = diag::export();
    let diag1 = String::from_utf16_lossy(&diag1_u16);
    check(!diag1.contains("event=ascii"), "denied non-owner SetAscii writes no ascii diag");

    // 3. Owner A sends T_SET_ASCII(true) -> translated '!' enters preedit; T_SET_ASCII(false) closes run.
    let ServerMsg::Out(a_on) = a.call(&ClientMsg::SetAscii { ctx: 1, on: true }) else {
        fail("expected Out from owner SetAscii(true)");
    };
    check(a_on.handled && !a_on.core_error && !a_on.took_over && a_on.preedit == w("G"), "owner SetAscii(true) succeeds");
    let o_bang = a.key(1, '!');
    check(o_bang.preedit == w("G!"), "translated '!' enters preedit in ascii mode");
    let ServerMsg::Out(a_off) = a.call(&ClientMsg::SetAscii { ctx: 1, on: false }) else {
        fail("expected Out from owner SetAscii(false)");
    };
    check(!a_off.core_error && a_off.english_run_utf16_len == 0, "owner SetAscii(false) settles");

    let (_, empty2, diag2_u16) = diag::export();
    let diag2 = String::from_utf16_lossy(&diag2_u16);
    check(!empty2 && diag2.contains("event=ascii tag=ascii_on") && diag2.contains("event=ascii tag=ascii_off"), "DiagLog=1 records host-observed T_SET_ASCII");
    check(!diag2.contains("interrupted") && !diag2.contains("G!"), "no interrupted and no typed text in diag");

    // 4. DiagLog=0 suppresses ascii diag.
    diag::set_enabled(false);
    let _ = a.call(&ClientMsg::SetAscii { ctx: 1, on: true });
    let (_, empty3, text3) = diag::export();
    check(empty3 && text3.is_empty(), "DiagLog=0 records nothing");

    a.send(&ClientMsg::Release { ctx: 1 });
    diag::init(true);
    crate::testkit::restore_test_baseline();
}

/// WIN-W12 S2, S3 / §3.1: real restricted-token pipe client receives `app_chat_state == 0` in `Welcome`
/// and is silently disconnected with zero reply and zero side effect on `T_MENU_ACTION`.
#[test]
fn w12_restricted_client_menu_action_drops_without_reply_and_app_chat_hidden() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        CreateRestrictedToken, ImpersonateLoggedOnUser, RevertToSelf, CREATE_RESTRICTED_TOKEN_FLAGS, PSID, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let pipe_w = server_name().to_vec();
    quiet();
    crate::testkit::restore_test_baseline();

    let before_pred = engine::client_config().prediction;
    let me = token::process_facts().need("own token");
    let user_sid = me.user.clone();

    let handle = std::thread::spawn(move || {
        let mut proc_tok = HANDLE::default();
        // SAFETY: current process token, closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY, &mut proc_tok) }.need("OpenProcessToken");
        let restrict_sids = [SID_AND_ATTRIBUTES { Sid: PSID(user_sid.as_ptr() as *mut _), Attributes: 0 }];
        let mut rtok = HANDLE::default();
        // SAFETY: valid token and SID array; closed below.
        let made = unsafe { CreateRestrictedToken(proc_tok, CREATE_RESTRICTED_TOKEN_FLAGS(0), None, None, Some(&restrict_sids), &mut rtok) };
        // SAFETY: opened above.
        unsafe {
            let _ = CloseHandle(proc_tok);
        }
        made.need("CreateRestrictedToken");

        // SAFETY: impersonate restricted token strictly for opening the named pipe.
        unsafe { ImpersonateLoggedOnUser(rtok) }.need("ImpersonateLoggedOnUser");
        let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        // SAFETY: NUL-terminated pipe name.
        let h = unsafe { CreateFileW(PCWSTR(pipe_w.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("restricted pipe open");
        // SAFETY: revert immediately.
        unsafe {
            let _ = RevertToSelf();
            let _ = CloseHandle(rtok);
        }

        let mut c = Client { pipe: Pipe::new(h).need("event"), seq: 0 };
        match c.call(&ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: w("notepad.exe") }) {
            ServerMsg::Welcome { config, .. } => {
                check(config.app_chat_state == proto::APP_CHAT_HIDDEN, "restricted client gets app_chat_state == 0");
            }
            _ => fail("restricted client did not get Welcome"),
        }
        // S2: sending T_MENU_ACTION disconnects silently with zero reply and zero side effect.
        c.send(&ClientMsg::MenuAction { action: proto::MenuAction::TogglePrediction as u8 });
        check(c.pipe.read_frame(Some(Instant::now() + Duration::from_secs(3))).is_err(), "restricted client disconnected silently on MenuAction");
    });
    handle.join().expect("restricted client thread");

    check(engine::client_config().prediction == before_pred, "restricted MenuAction caused zero side effect");
}

/// WIN-W12 S2, S3, S8 / §3.1: authorized client receives same-`seq` `ServerMsg::Config` on `T_MENU_ACTION`,
/// authoritative server-side preconditions reject `ToggleRerank` when `rerank_levels_mask == 0`,
/// `ToggleAbbreviation` when `!prediction`, and `ToggleEnglish` when `layout == 1`, and a spoofed
/// `Hello.app_id` can NEVER pollute `AppProfiles`.
#[test]
fn w12_menu_action_same_seq_config_preconditions_and_no_hello_spoof() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();
    crate::testkit::restore_test_baseline();

    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::testkit::restore_test_baseline();
        }
    }
    let _restore = Restore;

    // Connect with a spoofed `Hello.app_id` to prove S3 ignores it completely.
    let mut c = {
        let name = server_name();
        let access = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        // SAFETY: NUL-terminated pipe name.
        let h = unsafe { CreateFileW(PCWSTR(name.as_ptr()), access, FILE_SHARE_MODE(0), None, OPEN_EXISTING, flags, None) }.need("pipe open");
        let mut cli = Client { pipe: Pipe::new(h).need("event"), seq: 0 };
        match cli.call(&ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid: std::process::id(), tid: 0, app_id: w("spoofed_evil.exe") }) {
            ServerMsg::Welcome { .. } => cli,
            _ => fail("expected Welcome"),
        }
    };

    // 1. ToggleRerank with rerank_levels_mask == 0 is rejected (no mutation), still returns same-seq Config.
    let orig_rerank = engine::client_config().rerank;
    let orig_mask = engine::probe::rerank_levels_mask();
    engine::probe::set_test_rerank_levels_mask(0);
    match c.call(&ClientMsg::MenuAction { action: proto::MenuAction::ToggleRerank as u8 }) {
        ServerMsg::Config(cfg) => check(cfg.rerank == orig_rerank && cfg.rerank_levels_mask == 0, "ToggleRerank with rerank_levels_mask == 0 rejected"),
        _ => fail("expected Config for ToggleRerank"),
    }
    engine::probe::set_test_rerank_levels_mask(orig_mask);

    // 2. ToggleAbbreviation with prediction == false is rejected, returns same-seq Config.
    let orig_abbr = engine::client_config().abbreviation;
    check(!engine::client_config().prediction, "baseline has prediction == false");
    match c.call(&ClientMsg::MenuAction { action: proto::MenuAction::ToggleAbbreviation as u8 }) {
        ServerMsg::Config(cfg) => check(cfg.abbreviation == orig_abbr, "ToggleAbbreviation with !prediction rejected"),
        _ => fail("expected Config for ToggleAbbreviation"),
    }

    // 3. ToggleEnglish with layout == 1 (ETen) is rejected, returns same-seq Config.
    let orig_english = engine::client_config().english;
    engine::probe::set_test_layout_abbr(1, false);
    match c.call(&ClientMsg::MenuAction { action: proto::MenuAction::ToggleEnglish as u8 }) {
        ServerMsg::Config(cfg) => check(cfg.english == orig_english, "ToggleEnglish with layout == 1 rejected"),
        _ => fail("expected Config for ToggleEnglish"),
    }
    engine::probe::set_test_layout_abbr(0, false);

    // 4. ToggleThisAppChat with profile_mode == 1 (forced chat) is rejected and NEVER writes spoofed Hello.app_id.
    engine::update_in_place_field(|s| s.profile_mode = 1);
    match c.call(&ClientMsg::MenuAction { action: proto::MenuAction::ToggleThisAppChat as u8 }) {
        ServerMsg::Config(_) => {}
        _ => fail("expected Config for ToggleThisAppChat"),
    }
    let hkcu_settings = crate::settings_reg::read_initial_settings().settings;
    check(!hkcu_settings.app_profiles.contains_key("spoofed_evil.exe"), "spoofed Hello.app_id must NEVER enter AppProfiles");

    // 5. Blocked/AppContainer/shanjie-settings.exe always compute app_chat_state == 0 (S3 / W5 F10).
    check(engine::app_chat_state_for(None) == proto::APP_CHAT_HIDDEN, "None identity gives app_chat_state == 0");
    check(crate::startup::is_app_chat_blocked("shanjie-settings.exe") && crate::startup::is_app_chat_blocked("shanjie-host.exe"), "settings/host blocked from app_chat");
}

/// WIN-FIX-A: `ConfigCache` refreshes `learning_status_flags` via `sync_learning_flags_if_changed`
/// across `key_with_auth` and `set_ascii_with_auth` rewrites and clears back to 0 on `clear_learning()`.
#[test]
fn config_cache_refreshes_learning_status_flags_across_rewrites_and_clear() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    server_name();
    quiet();

    let dir = std::env::temp_dir().join(format!("shanjie-win-fix-a-cfg-flags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _shared = install_test_engine_with_learning(&dir);
    check(engine::client_config().learning_status_flags == 0, "fresh store starts with flags == 0 in ConfigCache");

    let owner = engine::Owner { conn: 9501, ctx: 1 };
    let auth = engine::LearnAuth { write: true, read: true };
    let obstacle = dir.join("learning.tsv.tmp");
    let discord = Some(crate::profile::AppIdentity::from_name("discord.exe"));

    // 1. key_with_auth rewrite failure sets LEARNING_STATUS_CANNOT_SAVE in ConfigCache.
    std::fs::create_dir_all(&obstacle).expect("create obstacle dir");
    let _ = teach_newword(owner, auth);
    check(
        engine::client_config().learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE,
        "key_with_auth rewrite failure updates ConfigCache learning_status_flags",
    );
    check(
        engine::client_config_for(discord).learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE,
        "client_config_for observes updated ConfigCache learning_status_flags",
    );

    let _ = std::fs::remove_dir(&obstacle);
    check(engine::clear_learning(), "clear_learning clears obstacle state");
    check(engine::client_config().learning_status_flags == 0, "clear_learning resets ConfigCache learning_status_flags to 0");

    // 2. set_ascii_with_auth 128-unit auto-commit rewrite failure also updates ConfigCache.
    for k in parse_keys("q / 6 c j i 3 u 4") {
        eng_key(owner, k, auth);
    }
    let w_open = eng_key(owner, kind(DOWN), auth);
    check(w_open.candidate_selected >= 0 && w_open.candidates.len() >= 2, "window opens for pick_with_auth");
    match engine::pick_with_auth(owner, 1, auth) {
        engine::Answer::Out(o) => check(!o.core_error, "pick_with_auth succeeds"),
        _ => fail("expected Out from pick_with_auth"),
    }
    let syl_keys = parse_keys("s u 3");
    for _ in 0..124 {
        for &k in &syl_keys {
            eng_key(owner, k, auth);
        }
    }
    match engine::set_ascii_with_auth(owner, true, auth) {
        engine::Answer::Out(o) => check(!o.core_error, "set_ascii_with_auth(true) succeeds"),
        _ => fail("expected Out from set_ascii_with_auth(true)"),
    }
    eng_key(owner, Key { kind: 1, ch: u32::from('z'), modifiers: 0 }, auth);
    std::fs::create_dir_all(&obstacle).expect("create obstacle dir for set_ascii");
    match engine::set_ascii_with_auth(owner, false, auth) {
        engine::Answer::Out(o) => check(!o.core_error && !o.commit.is_empty(), "set_ascii_with_auth(false) auto-commits"),
        _ => fail("expected Out from set_ascii_with_auth(false)"),
    }
    check(
        engine::client_config().learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE,
        "set_ascii_with_auth rewrite failure updates ConfigCache learning_status_flags",
    );

    let _ = std::fs::remove_dir(&obstacle);
    check(engine::clear_learning(), "second clear_learning succeeds");
    check(engine::client_config().learning_status_flags == 0, "second clear_learning resets ConfigCache learning_status_flags to 0");

    engine::release(owner);
    restore_no_learning_test_engine();
    let _ = std::fs::remove_dir_all(&dir);
}
