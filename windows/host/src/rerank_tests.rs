//! The semantic rerank in the host (docs/spec/windows-tip.md §5.2, §5.5 and §5.11 item 12), against the engine module and the real core, with no pipe in between:
//! `engine::key`, `engine::poll`, `engine::release` and `engine::drop_connection` are what a connection thread calls, with the owner it made of its own
//! connection id. Runs on every platform that has the models (scripts/fetch-models.sh). The tests share the one installed engine, so they run one at a time, and
//! each leaves it with no owner and no job.
//!
//! The sentence is row 65 of dev302 (`shanjie --selftest` types the same one, docs/spec/semantic-rerank.md §8.4): with the rerank the composition changes one
//! character. What it must say on and off is asked from the core itself (`Direct`), and the two must differ.
use crate::engine::{self, probe, Answer, Owner};
use crate::testkit::{check, fail, installed, kind, parse_keys, quiet, repo_root, restore_test_baseline, w, Direct, Need, ENTER, ONE_AT_A_TIME};
use shanjie_win_proto::settings::Settings;
use shanjie_win_proto::{self as proto, Key, Out, PollResult, Polled, ServerMsg};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// ㄨㄛˇ ㄉㄥˇ ㄧ ㄒㄧㄚˋ ㄗㄞˋ ㄍㄨㄛˋ ㄑㄩˋ on the standard layout (key scheme 0: Space is the first tone).
const SENTENCE: &str = "j i 3 2 / 3 u space v u 8 4 y 9 4 e j i 4 f m 4";

fn not_yours() -> Polled {
    Polled { config_gen: engine::config_gen(), pending: false, pred_pending: false, what: PollResult::Idle }
}

/// (the composition with the rerank off, with the rerank on): the core's own answers for `SENTENCE`.
fn texts() -> &'static (Vec<u16>, Vec<u16>) {
    static T: OnceLock<(Vec<u16>, Vec<u16>)> = OnceLock::new();
    T.get_or_init(|| {
        let (off, sent_off, jobs_off) = Direct::with(0, false).typed(SENTENCE);
        let (on, sent_on, jobs_on) = Direct::with(0, true).typed(SENTENCE);
        check(jobs_off == 0, "with the rerank off no key leaves a job (the `Rerank` value 0)");
        check(jobs_on > 0, "with the rerank on the keys leave jobs");
        check(off == sent_off && on == sent_on, "Enter sends what is shown");
        check(off != on, "the sentence reads differently with the rerank on");
        check(off == w("我等一下在過去") && on == w("我等一下再過去"), "the two readings are those of the selftest");
        (off, on)
    })
}

struct Session {
    _one: MutexGuard<'static, ()>,
    takes: u64,
    frees: u64,
}

/// One test at a time on the installed engine; the counters of the jobs as they are now.
fn session() -> Session {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    texts();
    quiet();
    idle();
    Session { _one: one, takes: probe::TAKES.load(Ordering::SeqCst), frees: probe::FREES.load(Ordering::SeqCst) }
}

impl Session {
    /// Jobs handed out since the session began.
    fn takes(&self) -> u64 {
        probe::TAKES.load(Ordering::SeqCst) - self.takes
    }
    fn frees(&self) -> u64 {
        probe::FREES.load(Ordering::SeqCst) - self.frees
    }
    /// The end of every test: nobody owns the engine, the rerank thread is idle, and every job handed out was freed.
    fn end(self, owners: &[Owner]) {
        for o in owners {
            engine::release(*o);
        }
        idle();
        check(probe::owner().is_none(), "nobody owns the engine at the end");
        check(self.takes() > 0, "the test made jobs");
        check(self.takes() == self.frees(), "every job handed out was freed (rerank_free count == rerank_take count)");
    }
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !f() {
        if Instant::now() > until {
            fail(what);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// No job waits and the rerank thread holds none.
fn idle() {
    wait_for("the rerank thread comes to rest", probe::idle);
}

/// Owners of connections no server made: ids far above the pipe server's own counter.
fn owner(ctx: u64) -> Owner {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
    Owner { conn: NEXT.fetch_add(1, Ordering::SeqCst), ctx }
}

fn key(me: Owner, k: Key) -> Out {
    match engine::key(me, k) {
        Answer::Out(o) => {
            check(o.ran && !o.core_error && proto::out_ok(&o), "a usable Out");
            o
        }
        Answer::Busy => fail("the engine was busy"),
        Answer::NotReady => fail("the engine was not ready"),
    }
}

/// Types the tokens for `me`; the answer to the last key.
fn type_keys(me: Owner, keys: &str) -> Out {
    parse_keys(keys).into_iter().map(|k| key(me, k)).last().need("at least one key")
}

/// Types `SENTENCE`: the answer to its last key shows the n-gram's text and says a rerank is pending.
fn type_sentence(me: Owner) -> Out {
    let o = type_keys(me, SENTENCE);
    check(o.preedit == texts().0, "the key's answer shows the n-gram's text");
    check(o.pending, "the key's answer says a rerank is pending");
    o
}

fn finished(me: Owner) {
    wait_for("the job of the sentence finishes", || probe::has_done(me));
}

/// The snapshot a poll must give now: its number, and the text checked.
fn snapshot(me: Owner, acked: u64) -> (u64, Out) {
    match engine::poll(me, acked) {
        Polled { pending: true, what: PollResult::Snapshot { snap, out }, .. } => {
            check(proto::snapshot_ok(&out), "the snapshot passes the client's checks");
            check(out.preedit == texts().1, "the snapshot is the reranked text");
            check(out.pending, "the snapshot's own flag is set: it is not confirmed yet");
            (snap, out)
        }
        _ => fail("the poll did not give a snapshot with the flag set"),
    }
}

#[test]
fn the_owner_gets_the_rerank_by_asking_and_the_same_snapshot_until_it_confirms() {
    let s = session();
    let a = owner(7);
    type_sentence(a);
    finished(a);
    let (id, out) = snapshot(a, 0);
    check(id > 0, "snapshot numbers start above 0 (0 is the client's `none yet`)");
    // Not confirmed: every poll gives the same one, and applies nothing again.
    for acked in [0, id + 1, u64::MAX] {
        let (again, out2) = snapshot(a, acked);
        check(again == id && out2 == out, "the same snapshot until its number comes back");
    }
    // Confirmed: nothing is pending any more.
    check(engine::poll(a, id) == not_yours(), "after the confirmation: idle, flag 0");
    check(engine::poll(a, id) == not_yours(), "and it stays so");
    // The engine holds the reranked composition: Enter sends it, and the answer's flag is 0.
    let o = key(a, kind(ENTER));
    check(o.commit == texts().1 && o.preedit.is_empty() && !o.pending, "Enter sends the reranked text");
    s.end(&[a]);
}

#[test]
fn a_snapshot_not_yet_confirmed_goes_when_the_owner_types_on() {
    let s = session();
    let a = owner(7);
    type_sentence(a);
    finished(a);
    let (id, _) = snapshot(a, 0);
    // An unfinished symbol does not decode again: no new job, and the key's answer is the whole (reranked) composition, so the snapshot is not kept.
    let o = type_keys(a, "s");
    check(o.preedit.starts_with(&texts().1) && o.preedit.len() > texts().1.len(), "the key's answer shows the reranked text and the symbol");
    check(!o.pending, "nothing is pending after it");
    check(engine::poll(a, 0) == not_yours() && engine::poll(a, id) == not_yours(), "no snapshot is sent again");
    s.end(&[a]);
}

#[test]
fn a_key_that_does_not_decode_again_keeps_the_job() {
    let s = session();
    let a = owner(7);
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let takes = s.takes();
    // An unfinished symbol while the job is still not run.
    let o = type_keys(a, "s");
    check(s.takes() == takes, "an unfinished symbol leaves no new job");
    check(o.pending && probe::in_flight(a), "the job of the sentence is still wanted");
    check(matches!(engine::poll(a, 0), Polled { pending: true, what: PollResult::Running, .. }), "a poll meanwhile says running");
    drop(gate);
    finished(a);
    match engine::poll(a, 0) {
        Polled { pending: true, what: PollResult::Snapshot { out, .. }, .. } => {
            check(proto::snapshot_ok(&out) && out.preedit.starts_with(&texts().1) && out.preedit.len() > texts().1.len(), "the snapshot is the reranked text with the symbol still there")
        }
        _ => fail("the poll after the symbol did not give the snapshot"),
    }
    s.end(&[a]);
}

#[test]
fn one_job_runs_at_a_time_and_a_new_job_replaces_the_waiting_one() {
    let s = session();
    let a = owner(7);
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    // Key by key; once the first job exists the rerank thread is given the time to pick it up, and stands at the gate with it while the rest is typed.
    let mut picked = false;
    for k in parse_keys(SENTENCE) {
        key(a, k);
        if !picked && s.takes() == 1 {
            wait_for("the rerank thread picks the first job", || probe::RUNNING.load(Ordering::SeqCst) == 1);
            picked = true;
        }
    }
    // Of the jobs that followed only the newest waits.
    let n = s.takes();
    check(n >= 3, "the sentence leaves a job after several of its syllables");
    check(probe::queued(), "the newest job waits behind the running one");
    check(s.frees() == n - 2, "every job but the running one and the newest was freed when it was replaced");
    check(matches!(engine::poll(a, 0), Polled { pending: true, what: PollResult::Running, .. }), "a poll says running");
    drop(gate);
    finished(a);
    check(s.frees() == n - 1, "the job that was running for an older composition was freed by the rerank thread");
    check(probe::RUNNING_MAX.load(Ordering::SeqCst) == 1, "never two runs at once");
    snapshot(a, 0);
    s.end(&[a]);
}

#[test]
fn another_owner_drops_the_jobs_and_gets_nothing_of_them() {
    let s = session();
    let (a, b) = (owner(7), owner(7));
    type_sentence(a);
    finished(a);
    let o = type_keys(b, "s");
    check(o.took_over && o.preedit == w("ㄋ"), "B takes the engine and sees only its own key");
    check(!probe::has_done(a) && !probe::has_done(b), "A's finished job is gone");
    check(engine::poll(a, 0) == not_yours(), "A gets nothing");
    check(engine::poll(b, 0) == not_yours(), "B has nothing to get");
    s.end(&[a, b]);
}

#[test]
fn an_enter_waits_at_most_100_ms_for_a_job_and_then_sends_what_is_shown() {
    let s = session();
    let a = owner(7);
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let o = key(a, kind(ENTER));
    let took = t0.elapsed();
    check(probe::ENTER_WAITS.load(Ordering::SeqCst) == waits + 1, "the Enter waited for the job");
    check(took >= Duration::from_millis(95), "it waited the whole limit");
    // The limit itself is 100 ms; the margin is for a loaded test machine, not part of the rule.
    check(took < Duration::from_millis(500), "and not much longer");
    check(o.commit == texts().0 && o.preedit.is_empty() && !o.pending, "it sent the text that was shown");
    drop(gate);
    s.end(&[a]);
}

#[test]
fn an_enter_after_the_job_finished_sends_the_reranked_text_without_waiting() {
    let s = session();
    let a = owner(7);
    type_sentence(a);
    finished(a);
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let o = key(a, kind(ENTER));
    check(o.commit == texts().1 && o.preedit.is_empty(), "the Enter sends the reranked text though nobody polled");
    check(probe::ENTER_WAITS.load(Ordering::SeqCst) == waits, "and it did not wait");
    s.end(&[a]);
}

#[test]
fn an_enter_with_the_window_open_does_not_wait() {
    let s = session();
    let a = owner(7);
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let o = type_keys(a, "down");
    check(o.candidate_selected >= 0, "the window is open");
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let o = key(a, kind(ENTER));
    check(probe::ENTER_WAITS.load(Ordering::SeqCst) == waits, "an Enter that picks a row does not wait");
    check(o.candidate_selected == -1 && !o.preedit.is_empty() && o.commit.is_empty(), "it picked the row and the composition stays");
    drop(gate);
    s.end(&[a]);
}

/// Runs `f` on another thread; `None` when it has not come back in 20 s (a deadlock).
fn elsewhere<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

fn back<T>(rx: mpsc::Receiver<T>, what: &str) -> T {
    rx.recv_timeout(Duration::from_secs(20)).ok().need(what)
}

#[test]
fn while_an_enter_waits_other_connections_are_served_and_a_new_owner_stops_the_apply() {
    let s = session();
    let (a, b) = (owner(7), owner(7));
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let enter = elsewhere(move || engine::key(a, kind(ENTER)));
    wait_for("A's Enter starts to wait", || probe::ENTER_WAITS.load(Ordering::SeqCst) == waits + 1);
    // B's key while A waits: not `Busy`. B takes the engine.
    match engine::key(b, parse_keys("s")[0]) {
        Answer::Out(o) => check(o.took_over && o.preedit == w("ㄋ"), "B's key is answered while A's Enter waits"),
        _ => fail("B's key got Busy or NotReady while A's Enter waited"),
    }
    // The job would finish now, but A no longer owns the engine: nothing is applied, and A's Enter is the key of a new owner on an empty engine.
    drop(gate);
    match back(enter, "A's Enter comes back") {
        Answer::Out(o) => {
            check(o.took_over, "A is told the engine changed hands");
            check(o.commit.is_empty() && o.preedit.is_empty(), "A's Enter sends neither the n-gram text nor the reranked one");
        }
        _ => fail("A's Enter got no Out"),
    }
    check(engine::poll(a, 0) == not_yours() && engine::poll(b, 0) == not_yours(), "no snapshot for either");
    s.end(&[a, b]);
}

#[test]
fn a_release_of_another_connection_while_an_enter_waits_does_not_deadlock() {
    let s = session();
    let (a, b) = (owner(7), owner(9));
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let enter = elsewhere(move || engine::key(a, kind(ENTER)));
    wait_for("A's Enter starts to wait", || probe::ENTER_WAITS.load(Ordering::SeqCst) == waits + 1);
    // Release and a closed connection wait for the engine lock; A's Enter gave it up, so they come back at once, and they are not A's: A keeps the engine.
    back(elsewhere(move || engine::release(b)), "B's Release comes back while A's Enter waits");
    back(elsewhere(move || engine::drop_connection(b.conn)), "B's closed connection is cleaned up while A's Enter waits");
    match back(enter, "A's Enter comes back") {
        Answer::Out(o) => check(!o.took_over && o.commit == texts().0, "A's Enter sends what was shown"),
        _ => fail("A's Enter got no Out"),
    }
    drop(gate);
    s.end(&[a, b]);
}

#[test]
fn a_poll_never_waits_for_the_engine_and_a_non_owner_never_touches_it() {
    let s = session();
    let (a, b) = (owner(7), owner(7));
    type_sentence(a);
    finished(a);
    {
        // The engine lock is held (as by a key of some connection in the core).
        let _held = probe::hold();
        check(matches!(engine::poll(a, 0), Polled { pending: true, what: PollResult::Running, .. }), "the owner's poll cannot take the lock: running, flag 1");
        // Not the owner: the same fixed answer as ever, with the lock held by someone else, so it was not waited for.
        check(engine::poll(b, 0) == not_yours(), "B with A's ctx: the fixed answer");
        check(engine::poll(Owner { ctx: 8, ..a }, 0) == not_yours(), "A with another ctx: the fixed answer");
        check(matches!(engine::key(b, parse_keys("s")[0]), Answer::Busy), "a key meanwhile is Busy");
    }
    // The same askers with the lock free: byte for byte the same answer but for the seq, and it is 27 bytes (PROTO 5), so nothing of A's composition is in it.
    let frame = |seq: u64, p: Polled| proto::encode_server(seq, &ServerMsg::Polled(p)).need("encode");
    let fixed = frame(1, not_yours());
    for (seq, asker) in [(2u64, b), (3, Owner { ctx: 8, ..a }), (u64::MAX, Owner { conn: b.conn, ctx: 8 })] {
        for acked in [0, 1, u64::MAX] {
            let f = frame(seq, engine::poll(asker, acked));
            check(f.len() == proto::HEADER_LEN + 11 && f[..8] == fixed[..8] && f[proto::HEADER_LEN..] == fixed[proto::HEADER_LEN..], "a non-owner's answer is fixed but for the seq");
            check(f[8..16] == seq.to_le_bytes(), "and carries the seq of its poll");
        }
    }
    check(probe::has_done(a), "none of those polls touched A's finished job");
    // A, with its own ctx, still gets its snapshot.
    snapshot(a, 0);
    s.end(&[a, b]);
}

#[test]
fn the_snapshot_is_gone_after_a_release_a_reset_a_closed_connection_or_a_new_owner() {
    let s = session();
    for way in 0..5 {
        let (a, b) = (owner(7), owner(7));
        type_sentence(a);
        finished(a);
        snapshot(a, 0);
        match way {
            0 => engine::release(a),
            // `Reset` and a closed connection are the same call in the server.
            1 => engine::drop_connection(a.conn),
            2 => {
                type_keys(b, "s");
            }
            // Someone else's Release or closed connection: the snapshot is cleared whoever sent it; A still owns the engine.
            3 => engine::release(b),
            _ => engine::drop_connection(b.conn),
        }
        check(engine::poll(a, 0) == not_yours(), "A, asking with its old ctx, gets `idle` and no snapshot");
        if way >= 3 {
            // The engine still holds A's reranked composition, and the next key's answer carries it.
            check(key(a, kind(ENTER)).commit == texts().1, "A's composition itself is untouched by B's Release");
        }
        engine::release(a);
        engine::release(b);
    }
    s.end(&[]);
}

#[test]
fn a_finished_job_nobody_asked_for_is_freed_once_on_every_way_out() {
    let s = session();
    for way in 0..4 {
        let (a, b) = (owner(7), owner(7));
        type_sentence(a);
        finished(a);
        let (takes, frees) = (s.takes(), s.frees());
        check(frees == takes - 1, "only the finished job is alive");
        match way {
            // (a) a key that decodes again: ㄋㄧˇ leaves a new job, which replaces the finished one.
            0 => {
                type_keys(a, "s u 3");
                check(s.takes() > takes, "the new syllable left a new job");
            }
            // (b) B takes over.
            1 => {
                type_keys(b, "s");
            }
            // (c) Release.
            2 => engine::release(a),
            // (d) the connection closes.
            _ => engine::drop_connection(a.conn),
        }
        engine::release(a);
        engine::release(b);
        idle();
        check(s.takes() == s.frees(), "rerank_free count == rerank_take count");
    }
    s.end(&[]);
}

/// The warm-up (docs/spec/windows-tip.md §5.2) on an engine with the rerank on: the job its keys leave is taken and freed, never run, and nothing is left behind.
#[test]
fn the_warm_up_frees_the_job_its_keys_leave() {
    let s = session();
    let core = Direct::with(0, true);
    // SAFETY: a live engine of this test, used on this thread only.
    check(unsafe { engine::warm_with(core.0, &engine::WARM_KEYS) }, "the warm-up resets");
    check(s.takes() == 1 && s.frees() == 1, "the warm-up's job was handed out and freed");
    check(core.settle().is_none(), "no job is left in the engine");
    let o = core.key(kind(ENTER));
    check(o.commit.is_empty() && o.preedit.is_empty(), "nothing is composed or committed after the warm-up");
    s.end(&[]);
}

/// The three sentences of the VM run (docs/spec/windows-tip.md §5.11 item 12), public rows whose reading differs with the rerank and is right with it: the keys on the
/// standard layout, the text with the rerank off, the text with it on. The on and off texts are what the evaluation CLI prints for the row with and without `--tinylm`
/// (the commands of §5.11 item 12); here the host's own engine types them key by key, in both key schemes.
pub const VM_RERANK_SENTENCES: &[(&str, &str, &str)] = &[
    // eval/dev/user-reported.txt: ㄋㄧˇ ㄗㄞˋ ㄒㄧㄢˇ ㄕˋ ㄧ ㄘˋ
    ("s u 3 y 9 4 v u 0 3 g 4 u space h 4", "你在顯示一次", "你再顯示一次"),
    // eval/dev/user-typing.txt: ㄨㄛˇ ㄅㄚˇ ㄒㄧㄤˋ ㄌㄧㄤˋ ㄗ ㄌㄧㄠˋ ㄎㄨˋ ㄐㄧㄚˋ ㄏㄠˇ ㄌㄜ˙
    ("j i 3 1 8 3 v u ; 4 x u ; 4 y space x u l 4 d j 4 r u 8 4 c l 3 x k 7", "我把向量資料庫價好了", "我把向量資料庫架好了"),
    // eval/dev/user-reported.txt: ㄗˋ ㄉㄨㄥˋ ㄍㄥ ㄒㄧㄣ ㄧㄝˇ ㄗㄨㄛˋ ㄕㄤˋ ㄑㄩˋ
    ("y 4 2 j / 4 e / space v u p space u , 3 y j i 4 g ; 4 f m 4", "自動更新也坐上去", "自動更新也做上去"),
];

#[test]
fn the_vm_sentences_read_as_the_cli_says_with_the_rerank_on_and_off() {
    for scheme in [0, 1] {
        let (off, on) = (Direct::with(scheme, false), Direct::with(scheme, true));
        for (keys, want_off, want_on) in VM_RERANK_SENTENCES {
            let (shown, sent, jobs) = off.typed(keys);
            check(jobs == 0 && shown == w(want_off) && sent == w(want_off), &format!("scheme {scheme}: rerank off"));
            let (shown, sent, jobs) = on.typed(keys);
            check(jobs > 0 && shown == w(want_on) && sent == w(want_on), &format!("scheme {scheme}: rerank on"));
            // Typed without ever applying a rerank, the engine with the rerank on shows the same text as the one with it off, key for key.
            on.reset();
            off.reset();
            for k in parse_keys(keys) {
                check(on.key(k) == off.key(k), &format!("scheme {scheme}: before a rerank applies, the answer is the n-gram's"));
            }
        }
    }
}

/// WIN-W1 §1.3 / §3.1: `catch_up()` releases `SHARED` while waiting for a rerank job; triggering a
/// `ShanjieShared` engine swap (both parked in `pending_eng` and promoted while `catch_up` waits)
/// must neither deadlock nor use-after-free the old engine.
#[test]
fn catch_up_and_concurrent_shanjie_shared_swap_never_deadlocks_or_uafs() {
    let s = session();
    let root = repo_root();
    let src = Direct::with(0, true);
    // SAFETY: `src.0` is a live engine with loaded models, exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;

    let new_eng_1 = engine::rebuild_from_shared(&shared, root, &cfg).need("first rebuild_from_shared");
    let new_eng_2 = engine::rebuild_from_shared(&shared, root, &cfg).need("second rebuild_from_shared");

    let a = owner(41);
    let gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
    type_sentence(a);
    let waits = probe::ENTER_WAITS.load(Ordering::SeqCst);
    let gen0 = probe::eng_gen();
    let frees0 = probe::ENGINE_FREES.load(Ordering::SeqCst);

    let enter = elsewhere(move || engine::key(a, kind(ENTER)));
    wait_for("A's Enter releases SHARED and waits in catch_up", || probe::ENTER_WAITS.load(Ordering::SeqCst) == waits + 1);

    // While A owns the engine and waits in catch_up: install_rebuilt parks non-blockingly in pending_eng.
    engine::install_rebuilt(new_eng_1, &cfg);
    check(probe::has_pending_eng(), "rebuilt engine parked in pending_eng while composition is active");
    check(probe::eng_gen() == gen0, "active engine not swapped while owner still holds composition");

    // Releasing A while catch_up waits promotes pending_eng and frees old engine outside SHARED.
    engine::release(a);
    check(!probe::has_pending_eng(), "pending_eng promoted on release");
    check(probe::eng_gen() == gen0 + 1, "eng_gen bumped on promotion");
    check(probe::ENGINE_FREES.load(Ordering::SeqCst) == frees0 + 1, "old engine freed outside SHARED");

    // A second swap while idle swaps immediately and frees the first rebuilt engine too.
    engine::install_rebuilt(new_eng_2, &cfg);
    check(probe::eng_gen() == gen0 + 2, "second swap bumped eng_gen");
    check(probe::ENGINE_FREES.load(Ordering::SeqCst) == frees0 + 2, "first rebuilt engine freed outside SHARED");

    drop(gate);
    match back(enter, "A's Enter returns without deadlock or UAF") {
        Answer::Out(o) => {
            check(o.took_over && o.commit.is_empty() && o.preedit.is_empty(), "Enter saw ownership lost and re-read fresh g.eng safely");
        }
        _ => fail("Enter did not return Out"),
    }

    restore_test_baseline();
    s.end(&[a]);
}

/// WIN-W1 §1.3 / §3.1 + WIN-W6: hot-reloading `KeyScheme`, `Rerank` (`0 -> 1` lazy thread), `Packs (29 -> 0)` via
/// `ShanjieShared` (including promotion after composition commit), and keeping the live engine on rebuild failure.
#[test]
fn hot_reload_key_scheme_rerank_packs_and_rebuild_failure() {
    let s = session();
    let root = repo_root();
    let src = Direct::with(0, true);
    // SAFETY: live engine exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let a = owner(42);
    let gen0 = engine::config_gen();

    // 1. Hot-switch KeyScheme 0 -> 1 (scheme 1 treats Space after composition as a space unit, not opening candidate window).
    let mut cfg = Settings::default();
    cfg.key_scheme = 1;
    cfg.rerank = true;
    let gen1 = engine::apply_settings_in_place(&cfg);
    check(gen1 > gen0 && engine::key_scheme() == 1 && engine::client_config().key_scheme == 1, "KeyScheme hot-switched to 1");
    let o = type_keys(a, "s u 3 space");
    check(o.candidate_selected == -1 && o.preedit == w("你 "), "scheme 1 Space inserts a space unit instead of opening window");
    engine::release(a);

    // 2. Hot-switch Rerank 1 -> 0 -> 1 (confirming 0 stops jobs and 0 -> 1 re-enables rerank cleanly).
    cfg.key_scheme = 0;
    cfg.rerank = false;
    engine::apply_settings_in_place(&cfg);
    let takes_before_off = s.takes();
    let o_off = type_keys(a, SENTENCE);
    check(!o_off.pending && s.takes() == takes_before_off, "Rerank=0 creates no rerank jobs");
    engine::release(a);

    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    type_sentence(a);
    finished(a);
    let (_, snap_out) = snapshot(a, 0);
    check(snap_out.preedit == texts().1, "Rerank 0 -> 1 hot-enable reranks again");
    engine::release(a);

    // 3. Hot-swap Packs (29 -> 0) parked during active composition, promoted automatically when Enter ends composition.
    type_keys(a, "s u 3");
    let mut no_packs = cfg.clone();
    no_packs.pack_acg = false;
    no_packs.pack_quotes = false;
    no_packs.pack_it = false;
    no_packs.pack_meme = false;
    no_packs.pack_beauty = false;
    check(engine::active_packs_mask(&no_packs) == 0, "packs mask is 0");
    let rebuilt_0 = engine::rebuild_from_shared(&shared, root, &no_packs).need("rebuild with packs=0");
    let gen_before_swap = probe::eng_gen();
    engine::install_rebuilt(rebuilt_0, &no_packs);
    check(probe::has_pending_eng() && probe::eng_gen() == gen_before_swap, "packs=0 engine parked while composing");
    let committed = key(a, kind(ENTER));
    check(committed.commit == w("你") && committed.preedit.is_empty(), "Enter commits active composition cleanly");
    check(!probe::has_pending_eng() && probe::eng_gen() == gen_before_swap + 1, "pending_eng promoted automatically after composition ended");

    // 4. Rebuild failure keeps existing live engine alive and usable (a directory at `acg-add.tsv` causes code 3).
    let bad_dir = std::env::temp_dir().join(format!("shanjie-w1-bad-packs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bad_dir);
    let _ = std::fs::create_dir_all(bad_dir.join("data").join("packs").join("acg-add.tsv"));
    check(engine::rebuild_from_shared(&shared, &bad_dir, &cfg).is_none(), "rebuild with unreadable pack file fails cleanly");
    let _ = std::fs::remove_dir_all(&bad_dir);
    let still_alive = type_keys(a, "s u 3 enter");
    check(still_alive.commit == w("你"), "existing live engine still works after rebuild failure");

    // Restore default packs (29) and baseline settings.
    let rebuilt_default = engine::rebuild_from_shared(&shared, root, &cfg).need("rebuild with default packs=29");
    engine::install_rebuilt(rebuilt_default, &cfg);
    restore_test_baseline();
    s.end(&[a]);
}

/// WIN-W6 §3.1: full 5-pack mask (`0x1F`, default `29` = ACG | IT | Meme | Beauty, Quotes off) across cold start and
/// `ShanjieShared` hot-switch (off vs on for `meme`, `beauty`, `quotes`, including mid-composition without breaking composition).
#[test]
fn all_five_packs_default_mask_29_and_hot_switch_via_shared() {
    // Representative unique words from data/packs/{acg,it,meme,beauty,quotes}-add.tsv:
    const ACG_KEYS: &str = "x j i 6 v m 0 6 g . 3 x u 3 r u 0 4"; // ㄌㄨㄛˊ-ㄒㄩㄢˊ-ㄕㄡˇ-ㄌㄧˇ-ㄐㄧㄢˋ -> 螺旋手裡劍
    const IT_KEYS: &str = "u / 6 a j 4 1 l 3 c j 4 f u 4"; // ㄧㄥˊ-ㄇㄨˋ-ㄅㄠˇ-ㄏㄨˋ-ㄑㄧˋ -> 螢幕保護器
    const MEME_KEYS: &str = "d k 3 u 3 n k 4 n k 4"; // ㄎㄜˇ-ㄧˇ-ㄙㄜˋ-ㄙㄜˋ -> 可以色色
    const BEAUTY_KEYS: &str = "a o 6 h 9 3 e l space"; // ㄇㄟˊ-ㄘㄞˇ-ㄍㄠ -> 眉彩膏
    const QUOTES_PREFIX_KEYS: &str = "a 8 3 2 j / space"; // ㄇㄚˇ-ㄉㄨㄥ
    const QUOTES_TAIL_KEYS: &str = "a o 6"; // ㄇㄟˊ
    const QUOTES_KEYS: &str = "a 8 3 2 j / space a o 6"; // ㄇㄚˇ-ㄉㄨㄥ-ㄇㄟˊ -> 馬冬梅

    let s = session();
    let root = repo_root();
    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    check(engine::active_packs_mask(&cfg) == 29, "default packs mask is 29 (ACG|IT|MEME|BEAUTY)");

    // 1. Cold-start check with default mask 29 (`load_with_settings`).
    {
        let direct_cold = Direct(engine::load_with_settings(root, &cfg).need("cold load with default mask 29"));
        let (shown, sent, _) = direct_cold.typed(MEME_KEYS);
        check(shown == w("可以色色") && sent == w("可以色色"), "cold default mask 29 decodes meme word");
        let (shown, sent, _) = direct_cold.typed(BEAUTY_KEYS);
        check(shown == w("眉彩膏") && sent == w("眉彩膏"), "cold default mask 29 decodes beauty word");
        let (shown, sent, _) = direct_cold.typed(QUOTES_KEYS);
        check(shown != w("馬冬梅") && sent != w("馬冬梅"), "cold default mask 29 keeps quotes pack off");
        let (shown, sent, _) = direct_cold.typed(ACG_KEYS);
        check(shown == w("螺旋手裡劍") && sent == w("螺旋手裡劍"), "cold default mask 29 decodes ACG word");
        let (shown, sent, _) = direct_cold.typed(IT_KEYS);
        check(shown == w("螢幕保護器") && sent == w("螢幕保護器"), "cold default mask 29 decodes IT word");
    }

    let src = Direct::with(0, true);
    // SAFETY: live engine exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let a = owner(71);

    // Helper: type keys, check preedit, then Enter and return committed UTF-16.
    let type_and_commit = |keys: &str| -> (Vec<u16>, Vec<u16>) {
        let o = type_keys(a, keys);
        let c = key(a, kind(ENTER));
        check(c.preedit.is_empty(), "Enter clears preedit");
        (o.preedit, c.commit)
    };

    // 2. Installed host starts at default mask 29: meme & beauty on, quotes off.
    let (p, c) = type_and_commit(MEME_KEYS);
    check(p == w("可以色色") && c == w("可以色色"), "installed default mask 29 decodes meme word");
    let (p, c) = type_and_commit(BEAUTY_KEYS);
    check(p == w("眉彩膏") && c == w("眉彩膏"), "installed default mask 29 decodes beauty word");
    let (p, c) = type_and_commit(QUOTES_KEYS);
    check(p != w("馬冬梅") && c != w("馬冬梅"), "installed default mask 29 has quotes off");

    // 3. Hot-switch meme OFF (mask 21): meme fails, beauty still works.
    let mut meme_off = cfg.clone();
    meme_off.pack_meme = false;
    check(engine::active_packs_mask(&meme_off) == 21, "meme off mask is 21");
    let eng_21 = engine::rebuild_from_shared(&shared, root, &meme_off).need("rebuild mask 21");
    engine::install_rebuilt(eng_21, &meme_off);
    let (p, c) = type_and_commit(MEME_KEYS);
    check(p != w("可以色色") && c != w("可以色色"), "meme off no longer decodes meme word");
    let (p, c) = type_and_commit(BEAUTY_KEYS);
    check(p == w("眉彩膏") && c == w("眉彩膏"), "meme off keeps beauty word working");

    // 4. Hot-switch beauty OFF (mask 5 = ACG | IT): beauty fails.
    let mut beauty_off = meme_off.clone();
    beauty_off.pack_beauty = false;
    check(engine::active_packs_mask(&beauty_off) == 5, "meme+beauty off mask is 5 (ACG|IT)");
    let eng_5 = engine::rebuild_from_shared(&shared, root, &beauty_off).need("rebuild mask 5");
    engine::install_rebuilt(eng_5, &beauty_off);
    let (p, c) = type_and_commit(BEAUTY_KEYS);
    check(p != w("眉彩膏") && c != w("眉彩膏"), "beauty off no longer decodes beauty word");

    // 5. Mid-composition hot-switch to all 5 packs ON (mask 0x1F = 31):
    //    must NOT break the active composition, and takes effect immediately once idle.
    let mid = type_keys(a, QUOTES_PREFIX_KEYS);
    check(!mid.preedit.is_empty(), "active composition before hot-switch");
    let mut all_on = cfg.clone();
    all_on.pack_quotes = true;
    check(engine::active_packs_mask(&all_on) == engine::PACK_ALL && engine::PACK_ALL == 0x1F, "all 5 packs mask is 0x1F (31)");
    let eng_31 = engine::rebuild_from_shared(&shared, root, &all_on).need("rebuild mask 31");
    let gen_before = probe::eng_gen();
    engine::install_rebuilt(eng_31, &all_on);
    check(probe::has_pending_eng() && probe::eng_gen() == gen_before, "mask 31 engine parked during composition");

    let tail = type_keys(a, QUOTES_TAIL_KEYS);
    check(!tail.took_over && tail.preedit.len() == 3 && tail.preedit != w("馬冬梅"), "active composition stays unbroken on old engine");
    let committed = key(a, kind(ENTER));
    check(!committed.commit.is_empty() && committed.commit != w("馬冬梅") && committed.preedit.is_empty(), "Enter commits old composition cleanly");
    check(!probe::has_pending_eng() && probe::eng_gen() == gen_before + 1, "mask 31 promoted immediately at idle boundary");

    // Immediately verify all 5 packs decode on mask 31!
    let (p, c) = type_and_commit(QUOTES_KEYS);
    check(p == w("馬冬梅") && c == w("馬冬梅"), "quotes on decodes quotes word immediately after idle boundary");
    let (p, c) = type_and_commit(MEME_KEYS);
    check(p == w("可以色色") && c == w("可以色色"), "mask 31 decodes meme word");
    let (p, c) = type_and_commit(BEAUTY_KEYS);
    check(p == w("眉彩膏") && c == w("眉彩膏"), "mask 31 decodes beauty word");
    let (p, c) = type_and_commit(ACG_KEYS);
    check(p == w("螺旋手裡劍") && c == w("螺旋手裡劍"), "mask 31 decodes ACG word");
    let (p, c) = type_and_commit(IT_KEYS);
    check(p == w("螢幕保護器") && c == w("螢幕保護器"), "mask 31 decodes IT word");

    // 6. Mid-composition hot-switch quotes back OFF (mask 29):
    //    in-flight quotes composition finishes as 馬冬梅, then mask 29 takes effect on next composition.
    let mid2 = type_keys(a, QUOTES_PREFIX_KEYS);
    check(!mid2.preedit.is_empty(), "active composition before switching quotes off");
    let eng_29 = engine::rebuild_from_shared(&shared, root, &cfg).need("rebuild mask 29");
    let gen_before2 = probe::eng_gen();
    engine::install_rebuilt(eng_29, &cfg);
    check(probe::has_pending_eng() && probe::eng_gen() == gen_before2, "mask 29 engine parked during composition");

    let tail2 = type_keys(a, QUOTES_TAIL_KEYS);
    check(!tail2.took_over && tail2.preedit == w("馬冬梅"), "in-flight composition completes on mask 31 without disruption");
    let committed2 = key(a, kind(ENTER));
    check(committed2.commit == w("馬冬梅") && committed2.preedit.is_empty(), "Enter commits in-flight 馬冬梅");
    check(!probe::has_pending_eng() && probe::eng_gen() == gen_before2 + 1, "mask 29 promoted immediately after commit");

    let (p, c) = type_and_commit(QUOTES_KEYS);
    check(p != w("馬冬梅") && c != w("馬冬梅"), "quotes off again immediately after idle boundary");

    restore_test_baseline();
    s.end(&[a]);
}

const LAZY_RERANK_CHILD_ENV: &str = "SHANJIE_LAZY_RERANK_CHILD";

/// Isolated subprocess body for `lazy_rerank_thread_starts_only_on_zero_to_one_transition`.
/// Returns immediately unless `SHANJIE_LAZY_RERANK_CHILD=1` so the main test process is unaffected.
#[test]
fn child_lazy_rerank_thread_startup() {
    if std::env::var_os(LAZY_RERANK_CHILD_ENV).is_none() {
        return;
    }
    let root = repo_root();
    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = false;

    // 1. Start with rerank=false: `rerank_thread` MUST NOT start.
    let e = engine::load_with_settings(root, &cfg).need("load engine with rerank=false");
    engine::install_with_settings(e, &cfg);
    check(probe::RERANK_THREAD_STARTS.load(Ordering::SeqCst) == 0, "rerank=false at startup spawns 0 rerank threads");

    let a = owner(91);
    let o_off = type_keys(a, SENTENCE);
    check(!o_off.pending && probe::RERANK_THREAD_STARTS.load(Ordering::SeqCst) == 0, "typing with rerank=false still spawns 0 rerank threads");
    engine::release(a);

    // 2. Hot-reload Rerank 0 -> 1: `rerank_thread` starts lazily exactly once and actively reranks.
    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    check(probe::RERANK_THREAD_STARTS.load(Ordering::SeqCst) == 1, "Rerank 0 -> 1 starts rerank_thread exactly once");
    type_sentence(a);
    finished(a);
    let (_, snap_out) = snapshot(a, 0);
    check(snap_out.preedit == w("我等一下再過去"), "lazily spawned rerank_thread produces reranked output");
    engine::release(a);

    // 3. Subsequent 1 -> 0 -> 1 transitions keep the single thread (count remains 1).
    cfg.rerank = false;
    engine::apply_settings_in_place(&cfg);
    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    check(probe::RERANK_THREAD_STARTS.load(Ordering::SeqCst) == 1, "subsequent 1 -> 0 -> 1 keeps rerank_thread count at 1");
}

/// WIN-W1 §3.1: in a fresh host process started with `Rerank=0`, no rerank thread is spawned until
/// hot-reload transitions `Rerank` from `0 -> 1`, and later `1 -> 0 -> 1` keeps the count at 1.
#[test]
fn lazy_rerank_thread_starts_only_on_zero_to_one_transition() {
    let exe = std::env::current_exe().need("current_exe");
    let out = std::process::Command::new(exe)
        .env(LAZY_RERANK_CHILD_ENV, "1")
        .args(["--exact", "rerank_tests::child_lazy_rerank_thread_startup", "--nocapture"])
        .output()
        .need("spawn lazy rerank child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    check(out.status.success() && stdout.contains("1 passed"), &format!("lazy rerank child failed: stdout={stdout} stderr={stderr}"));
}
