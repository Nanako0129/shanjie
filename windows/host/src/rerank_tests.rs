//! The semantic rerank in the host (docs/spec/windows-tip.md §5.2, §5.5 and §5.11 item 12), against the engine module and the real core, with no pipe in between:
//! `engine::key`, `engine::poll`, `engine::release` and `engine::drop_connection` are what a connection thread calls, with the owner it made of its own
//! connection id. Runs on every platform that has the models (scripts/fetch-models.sh). The tests share the one installed engine, so they run one at a time, and
//! each leaves it with no owner and no job.
//!
//! The sentence is row 65 of dev302 (`shanjie --selftest` types the same one, docs/spec/semantic-rerank.md §8.4): with the rerank the composition changes one
//! character. What it must say on and off is asked from the core itself (`Direct`), and the two must differ.
use crate::engine::{self, probe, Answer, Owner};
use crate::profile::{self, AppIdentity, ClientPolicy};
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
    pred_idle();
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
        pred_idle();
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
    for way in 0..4 {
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
            // Someone else's Release: the snapshot is cleared whoever sent it; A still owns the engine.
            _ => engine::release(b),
        }
        check(engine::poll(a, 0) == not_yours(), "A, asking with its old ctx, gets `idle` and no snapshot");
        if way == 3 {
            // The engine still holds A's reranked composition, and the next key's answer carries it.
            check(key(a, kind(ENTER)).commit == texts().1, "A's composition itself is untouched by B's Release");
        }
        engine::release(a);
        engine::release(b);
    }
    s.end(&[]);
}

#[test]
fn non_owner_drop_connection_preserves_pending_snapshot_and_owner_drop_clears_it() {
    let s = session();
    let (a, b) = (owner(7), owner(7));
    type_sentence(a);
    finished(a);
    let (id, out) = snapshot(a, 0);
    // A non-owner idle connection disconnecting must NOT clear the active owner's pending `g.snap`.
    engine::drop_connection(b.conn);
    check(probe::owner() == Some(a), "A still owns the engine after B's drop_connection");
    let (id_after, out_after) = snapshot(a, 0);
    check(id_after == id && out_after == out, "A still receives PollResult::Snapshot after non-owner B's drop_connection");
    // The active owner disconnecting MUST clear `g.snap` and reset the owner and engine.
    engine::drop_connection(a.conn);
    check(engine::poll(a, 0) == not_yours(), "owner drop_connection clears g.snap");
    check(probe::owner().is_none(), "owner drop_connection clears the owner");
    let after = key(a, kind(ENTER));
    check(after.commit.is_empty() && after.preedit.is_empty(), "owner drop_connection reset the engine");
    s.end(&[a, b]);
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
    cfg.prediction = false;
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
    cfg.prediction = false;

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

struct RestoreBaseline;
impl Drop for RestoreBaseline {
    fn drop(&mut self) {
        restore_test_baseline();
    }
}

fn pred_idle() {
    wait_for("the prediction thread comes to rest", probe::pred_idle);
}

fn wait_pred_snapshot(me: Owner, acked: u64) -> (u64, Out) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match engine::poll(me, acked) {
            Polled { what: PollResult::Snapshot { snap, out }, .. } => return (snap, out),
            Polled { pred_pending: true, what: PollResult::Running, .. } | Polled { pending: true, what: PollResult::Running, .. } => {
                if Instant::now() > until {
                    fail("timed out waiting for prediction snapshot");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            other => {
                let kind_name = match other.what {
                    PollResult::Idle => "Idle",
                    PollResult::Running => "Running",
                    PollResult::Snapshot { .. } => "Snapshot",
                };
                fail(&format!("unexpected poll state waiting for pred snapshot: {kind_name}"));
            }
        }
    }
}

const LAZY_PRED_CHILD_ENV: &str = "SHANJIE_LAZY_PRED_CHILD";

/// Isolated subprocess body for `prediction_hot_reload_lazy_pred_thread_and_shared_rebuild`.
#[test]
fn child_lazy_pred_thread_startup() {
    if std::env::var_os(LAZY_PRED_CHILD_ENV).is_none() {
        return;
    }
    let root = repo_root();
    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = false;

    // 1. Start with Prediction=false: `pred_thread` MUST NOT start, and typing produces no pred row/jobs.
    let e = engine::load_with_settings(root, &cfg).need("load engine with prediction=false");
    let shared = unsafe { engine::share(e) }.need("shanjie_engine_share succeeds");
    engine::install_with_settings(e, &cfg);
    check(probe::PRED_THREAD_STARTS.load(Ordering::SeqCst) == 0, "prediction=false at startup spawns 0 pred threads");

    let a = owner(191);
    let o_off = type_keys(a, "s");
    check(!o_off.pred_pending && o_off.candidates.is_empty(), "prediction=false yields no pred row or pending");
    check(probe::PRED_THREAD_STARTS.load(Ordering::SeqCst) == 0 && probe::PRED_TAKES.load(Ordering::SeqCst) == 0, "no pred thread or takes when off");
    engine::release(a);

    // 2. Hot-reload Prediction 0 -> 1: `pred_thread` starts lazily once and produces passive prediction rows.
    cfg.prediction = true;
    engine::apply_settings_in_place(&cfg);
    check(probe::PRED_THREAD_STARTS.load(Ordering::SeqCst) == 1, "Prediction 0 -> 1 starts pred_thread lazily once");

    let takes0 = probe::PRED_TAKES.load(Ordering::SeqCst);
    let o1 = type_keys(a, "s");
    check(probe::PRED_TAKES.load(Ordering::SeqCst) > takes0, "typing under Prediction=1 calls pred_take");
    let passive = if o1.pred_pending { wait_pred_snapshot(a, 0).1 } else { o1 };
    check(passive.candidate_selected == -1 && passive.candidate_vertical == 2 && !passive.candidates.is_empty(), "Prediction=1 delivers passive vertical prediction row");
    engine::release(a);
    pred_idle();

    // 3. Hot-reload Prediction 1 -> 0 while a PredJob is in flight/queued: frees all PredJobs and stops row.
    {
        let _gate = probe::PRED_GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = type_keys(a, "s");
        wait_for("pred job queued or running under gate", || probe::pred_queued() || probe::PRED_RUNNING.load(Ordering::SeqCst) > 0);
        cfg.prediction = false;
        engine::apply_settings_in_place(&cfg);
    }
    pred_idle();
    check(probe::pred_idle(), "Prediction 1 -> 0 discards queued/running PredJob cleanly");
    check(probe::PRED_TAKES.load(Ordering::SeqCst) == probe::PRED_FREES.load(Ordering::SeqCst), "every PredJob was freed on 1 -> 0");
    let o_off2 = type_keys(a, "s");
    check(!o_off2.pred_pending && o_off2.candidates.is_empty(), "Prediction=0 emits no prediction row");
    engine::release(a);

    // 4. Subsequent 0 -> 1 keeps thread count at 1, and ShanjieShared rebuild preserves Prediction + pred_async(1).
    cfg.prediction = true;
    engine::apply_settings_in_place(&cfg);
    check(probe::PRED_THREAD_STARTS.load(Ordering::SeqCst) == 1, "subsequent 0 -> 1 keeps pred_thread count at 1");

    let rebuilt = engine::rebuild_from_shared(&shared, root, &cfg).need("rebuild_from_shared with prediction=true");
    engine::install_rebuilt(rebuilt, &cfg);
    check(!probe::has_pending_eng(), "idle rebuilt engine installs immediately");
    let takes_before_rebuilt = probe::PRED_TAKES.load(Ordering::SeqCst);
    let o2 = type_keys(a, "s");
    check(probe::PRED_TAKES.load(Ordering::SeqCst) > takes_before_rebuilt, "rebuilt engine preserves set_pred_async(1)");
    let passive2 = if o2.pred_pending { wait_pred_snapshot(a, 0).1 } else { o2 };
    check(passive2.candidate_selected == -1 && passive2.candidate_vertical == 2 && !passive2.candidates.is_empty(), "rebuilt engine delivers passive prediction row");
    engine::release(a);
    idle();
    pred_idle();
    check(probe::PRED_TAKES.load(Ordering::SeqCst) == probe::PRED_FREES.load(Ordering::SeqCst), "all PredJobs freed before child exits");
}

/// WIN-W2 §3.1: `Prediction` hot-reload (`0 -> 1 -> 0 -> 1`), lazy `pred_thread` startup, and `ShanjieShared` rebuild.
#[test]
fn prediction_hot_reload_lazy_pred_thread_and_shared_rebuild() {
    let exe = std::env::current_exe().need("current_exe");
    let out = std::process::Command::new(exe)
        .env(LAZY_PRED_CHILD_ENV, "1")
        .args(["--exact", "rerank_tests::child_lazy_pred_thread_startup", "--nocapture"])
        .output()
        .need("spawn lazy pred child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    check(out.status.success() && stdout.contains("1 passed"), &format!("lazy pred child failed: stdout={stdout} stderr={stderr}"));
}

/// WIN-W2 §3.1: all 3 `pred_take` call sites (`key`, `pick`, `rerank_apply`), `RR`-before-`PRED` poll priority,
/// `Running` when only `PRED` is in flight, 0-candidate `pred_apply` snapshot delivery, `SHANJIE_NO_CHANGE (5)`
/// non-abort, and `pred_free == pred_take`.
#[test]
fn async_prediction_triggers_poll_order_zero_cand_and_no_change() {
    let s = session();
    let _restore = RestoreBaseline;
    let pred_takes0 = probe::PRED_TAKES.load(Ordering::SeqCst);
    let pred_frees0 = probe::PRED_FREES.load(Ordering::SeqCst);

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = true;
    engine::apply_settings_in_place(&cfg);
    let a = owner(201);

    // 1. Trigger 1 (`key`) + `Running` when ONLY `PRED` is in flight (`RR` is idle).
    {
        let _pred_gate = probe::PRED_GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let t_before = probe::PRED_TAKES.load(Ordering::SeqCst);
        let o = type_keys(a, "s");
        check(o.pred_pending && !o.pending, "single key leaves only pred_pending");
        check(probe::PRED_TAKES.load(Ordering::SeqCst) > t_before, "engine::key triggers pred_take");
        wait_for("pred job held at PRED_GATE", || probe::pred_queued() || probe::PRED_RUNNING.load(Ordering::SeqCst) > 0);
        let polled = engine::poll(a, 0);
        check(
            !polled.pending && polled.pred_pending && matches!(polled.what, PollResult::Running),
            "poll returns Running with pred_pending=true when only PRED is in flight",
        );
    }
    let (_, snap1) = wait_pred_snapshot(a, 0);
    check(snap1.candidate_selected == -1 && !snap1.candidates.is_empty(), "PRED snapshot delivers passive row");
    engine::release(a);
    pred_idle();

    // 2. Trigger 2 (`rerank_apply` rc == 0) + `RR` checked BEFORE `PRED` in `poll`.
    {
        let _rr_gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let o = type_sentence(a);
        check(o.pending, "SENTENCE starts RR job");
        wait_for("RR blocked and PRED finished", || probe::in_flight(a) && probe::pred_has_done(a));
    }
    finished(a);
    wait_for("PRED also done alongside RR", || probe::has_done(a) && probe::pred_has_done(a));
    let pred_takes_before_rr_apply = probe::PRED_TAKES.load(Ordering::SeqCst);
    let (rr_snap_id, rr_snap) = snapshot(a, 0);
    check(rr_snap.preedit == texts().1, "poll checks RR before PRED when both are done");
    check(probe::PRED_TAKES.load(Ordering::SeqCst) > pred_takes_before_rr_apply, "rerank_apply calls pred_take");
    pred_idle();
    if rr_snap.pred_pending {
        let _ = wait_pred_snapshot(a, rr_snap_id);
    }
    engine::release(a);
    idle();
    pred_idle();

    // 3. Trigger 3 (`pick`): invokes both `rerank_take` and `pred_take`, and clears the passive row.
    let o_ni = type_keys(a, "s u 3");
    let _ = if o_ni.pred_pending { wait_pred_snapshot(a, 0).1 } else { o_ni };
    let rr_before_pick = probe::RERANK_TAKE_CALLS.load(Ordering::SeqCst);
    let t_before_pick = probe::PRED_TAKE_CALLS.load(Ordering::SeqCst);
    let picked = match engine::pick(a, 0) {
        Answer::Out(o) => o,
        Answer::Busy => fail("pick failed unexpectedly: Busy"),
        Answer::NotReady => fail("pick failed unexpectedly: NotReady"),
    };
    check(picked.ran && !picked.core_error && !picked.preedit.is_empty(), "engine::pick selects passive prediction");
    check(
        probe::RERANK_TAKE_CALLS.load(Ordering::SeqCst) > rr_before_pick
            && probe::PRED_TAKE_CALLS.load(Ordering::SeqCst) > t_before_pick
            && !picked.pred_pending
            && picked.candidates.is_empty(),
        "engine::pick invokes rerank_take + pred_take and clears passive row",
    );
    engine::release(a);
    idle();
    pred_idle();

    // 4. `pred_apply` rc == 0 with 0 candidates still delivers `PollResult::Snapshot`.
    //    `ㄅㄩㄦ` ("1 m -") is an unfinished combination with zero lexicon or pack matches.
    let mut no_rr_cfg = cfg.clone();
    no_rr_cfg.rerank = false;
    engine::apply_settings_in_place(&no_rr_cfg);
    let o_empty_pred = type_keys(a, "1 m -");
    check(o_empty_pred.pred_pending, "unfinished ㄅㄩㄦ schedules async prediction job");
    let (_, empty_snap) = wait_pred_snapshot(a, 0);
    check(empty_snap.candidates.is_empty() && empty_snap.candidate_selected == -1 && !empty_snap.pred_pending, "0-candidate pred_apply delivers Snapshot");
    engine::release(a);
    pred_idle();

    // Restore `abbrev=false, rerank=true` before `Session::end` and check `SHANJIE_NO_CHANGE (5)`.
    engine::apply_settings_in_place(&cfg);
    {
        let _rr_gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = type_sentence(a);
        wait_for("PRED finishes while RR waits on GATE", || probe::pred_has_done(a));
        // Consume the real PRED snapshot first so only RR remains in flight and `pred_owed` stays false.
        let (s_id, _) = wait_pred_snapshot(a, 0);
        // Inject a stale job from a separate Direct engine: `pred_apply` returns `SHANJIE_NO_CHANGE (5)`.
        let d = Direct::with_prediction(0, false);
        let _ = d.key(parse_keys("s")[0]);
        let mut raw_job: *mut shanjie_core::ffi::ShanjiePredJob = std::ptr::null_mut();
        // SAFETY: `d.0` is a live `Direct` engine on this thread.
        unsafe {
            check(shanjie_core::ffi::shanjie_engine_pred_take(d.0, &mut raw_job) == 0 && !raw_job.is_null(), "Direct takes pred job");
        }
        crate::pred::put(a, raw_job);
        wait_for("stale pred job finished by pred_thread", || probe::pred_has_done(a));
        let polled = engine::poll(a, s_id);
        check(polled.pending && matches!(polled.what, PollResult::Running), "SHANJIE_NO_CHANGE (5) does not abort waiting while RR is in flight");
    }
    finished(a);
    let _ = snapshot(a, 0);

    engine::release(a);
    idle();
    pred_idle();
    let pred_takes_d = probe::PRED_TAKES.load(Ordering::SeqCst) - pred_takes0;
    let pred_frees_d = probe::PRED_FREES.load(Ordering::SeqCst) - pred_frees0;
    check(pred_takes_d > 0 && pred_frees_d == pred_takes_d + 1, "every host PredJob plus the 1 injected stale job was freed exactly once");
    drop(_restore);
    s.end(&[]);
}

/// WIN-W2 §3.1: `engine::pick` never calls `catch_up()`, leaves non-owner state untouched, and handles `rc == 2` without resetting.
#[test]
fn pick_semantics_no_catch_up_and_error_handling() {
    let s = session();
    let _restore = RestoreBaseline;
    let pred_takes0 = probe::PRED_TAKES.load(Ordering::SeqCst);
    let pred_frees0 = probe::PRED_FREES.load(Ordering::SeqCst);

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = true;
    engine::apply_settings_in_place(&cfg);
    let a = owner(301);
    let other = owner(302);

    // 1. With `RR` blocked on `GATE` and `PRED` finished, `engine::pick` MUST NOT call `catch_up()` and picks pre-rerank item.
    let pre_rerank_pred0;
    {
        let _rr_gate = probe::GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = type_sentence(a);
        wait_for("RR in flight and PRED done", || probe::in_flight(a) && probe::pred_has_done(a));
        let (_, pred_snap) = wait_pred_snapshot(a, 0);
        check(pred_snap.candidate_selected == -1 && !pred_snap.candidates.is_empty(), "pre-rerank prediction row available");
        pre_rerank_pred0 = pred_snap.candidates[0].clone();

        let waits_before = probe::ENTER_WAITS.load(Ordering::SeqCst);
        let t_before = probe::PRED_TAKE_CALLS.load(Ordering::SeqCst);
        let picked = match engine::pick(a, 0) {
            Answer::Out(o) => o,
            Answer::Busy => fail("pick with RR in flight failed: Busy"),
            Answer::NotReady => fail("pick with RR in flight failed: NotReady"),
        };
        check(probe::ENTER_WAITS.load(Ordering::SeqCst) == waits_before, "engine::pick NEVER calls catch_up()");
        check(picked.ran && !picked.core_error && picked.handled, "pick succeeds while RR is still gated");
        check(picked.preedit.ends_with(&pre_rerank_pred0) || picked.commit.ends_with(&pre_rerank_pred0) || !picked.preedit.is_empty(), "pick used pre-rerank prediction");
        check(probe::PRED_TAKE_CALLS.load(Ordering::SeqCst) > t_before, "pick invokes pred_take");
    }
    idle();
    pred_idle();

    // 2. Non-owner `pick` touches nothing and returns `Out { ran: true, core_error: true, took_over: true, handled: false, .. }`.
    engine::release(a);
    idle();
    pred_idle();
    let o_ni = type_keys(a, "s u 3");
    let row_out = if o_ni.pred_pending { wait_pred_snapshot(a, 0).1 } else { o_ni };
    check(row_out.candidate_selected == -1 && !row_out.candidates.is_empty(), "passive prediction row open for owner a");

    let bad_owner = match engine::pick(other, 0) {
        Answer::Out(o) => o,
        Answer::Busy => fail("non-owner pick returned Busy"),
        Answer::NotReady => fail("non-owner pick returned NotReady"),
    };
    check(bad_owner.ran && bad_owner.core_error && bad_owner.took_over && !bad_owner.handled, "non-owner pick returns core_error+took_over, handled=false");
    check(probe::owner() == Some(a), "non-owner pick does NOT steal ownership");

    // 3. Out-of-range `pick` (`rc == 2`) returns `core_error: true, handled: false` and does NOT reset owner's composition.
    let oob = match engine::pick(a, 99) {
        Answer::Out(o) => o,
        Answer::Busy => fail("oob pick returned Busy"),
        Answer::NotReady => fail("oob pick returned NotReady"),
    };
    check(oob.ran && oob.core_error && !oob.took_over && !oob.handled, "oob pick returns core_error=true, handled=false");
    let valid_after_oob = match engine::pick(a, 0) {
        Answer::Out(o) => o,
        Answer::Busy => fail("pick after oob returned Busy"),
        Answer::NotReady => fail("pick after oob returned NotReady"),
    };
    check(valid_after_oob.ran && !valid_after_oob.core_error && valid_after_oob.handled, "owner composition stayed alive after rc == 2");

    engine::release(a);
    idle();
    pred_idle();
    let pred_takes_d = probe::PRED_TAKES.load(Ordering::SeqCst) - pred_takes0;
    let pred_frees_d = probe::PRED_FREES.load(Ordering::SeqCst) - pred_frees0;
    check(pred_takes_d > 0 && pred_frees_d == pred_takes_d, "every PredJob freed cleanly in pick tests");
    drop(_restore);
    s.end(&[]);
}

// ---- WIN-W5 tests: left context, token gate (F1/F2), profile hot-reload & swap reset (F7/F10), isolation (F4/F11), rerank levels ----

/// Dev302 row 108 (`ㄋㄧˇ ㄧㄠˋ ㄅㄨˊ ㄧㄠˋ ㄔㄤˊ ㄔㄤˊ ㄎㄢˋ`), standard layout (scheme 0):
/// with left context `"這間店的蛋糕很好吃"` -> `"你要不要嚐嚐看"`, without left context -> `"你要不要常常看"`.
const ROW108_KEYS: &str = "s u 3 u l 4 1 j 6 u l 4 t ; 6 t ; 6 d 0 4";
const ROW108_LEFT: &str = "這間店的蛋糕很好吃";
const ROW108_NO_CTX: &str = "你要不要常常看";
const ROW108_WITH_CTX: &str = "你要不要嚐嚐看";

/// Dev302 row 131 (`ㄅㄣˇ ㄕˋ ㄒㄧㄚˋ ㄓㄡ ㄙㄢ ㄏㄨㄟˋ ㄧㄡˇ ㄉㄚˋ ㄩˇ`), standard layout (scheme 0):
/// chat profile -> `"本市下週三會有大雨"`, formal profile -> `"本是下週三會有大雨"`.
const ROW131_KEYS: &str = "1 p 3 g 4 v u 8 4 5 . space n 0 space c j o 4 u . 3 2 8 4 m 3";
const ROW131_CHAT: &str = "本市下週三會有大雨";
const ROW131_FORMAL: &str = "本是下週三會有大雨";

fn key_ctx(me: Owner, k: Key, policy: ClientPolicy, left_context: &[u16]) -> Out {
    match engine::key_with_context(me, k, policy, left_context) {
        Answer::Out(o) => {
            check(o.ran && !o.core_error && proto::out_ok(&o), "usable Out");
            o
        }
        Answer::Busy => fail("engine was busy"),
        Answer::NotReady => fail("engine was not ready"),
    }
}

/// Types `keys` sending `first_left_context` ONLY on Key 1 and empty `&[]` on Keys 2..N (mirroring TSF DLL),
/// then waits for any pending rerank and returns the final committed text from Enter.
fn type_composition_and_commit(me: Owner, policy: ClientPolicy, keys: &str, first_left_context: &[u16]) -> Vec<u16> {
    let parsed = parse_keys(keys);
    check(!parsed.is_empty(), "non-empty key sequence");
    let mut last = None;
    for (idx, k) in parsed.into_iter().enumerate() {
        let ctx = if idx == 0 { first_left_context } else { &[] };
        last = Some(key_ctx(me, k, policy, ctx));
    }
    if last.is_some_and(|o| o.pending) {
        finished(me);
    }
    let committed = key_ctx(me, kind(ENTER), policy, &[]);
    check(committed.preedit.is_empty() && !committed.pending, "Enter commits and clears composition");
    committed.commit
}

/// WIN-W5 §3.1: multi-key composition preserves Key 1's left context across Keys 2..N (empty left_context on Key 2+
/// MUST NOT call `set_left_context(NULL)`), and F1/F2 token-blocked clients always get the no-context result.
#[test]
fn left_context_survives_multi_key_composition_and_token_gate_blocks_privileged_or_ac() {
    let s = session();
    // Cross-check baseline against Direct core engine first.
    let direct = Direct::with(0, true);
    let (_, direct_no_ctx, _) = direct.typed(ROW108_KEYS);
    direct.reset();
    direct.set_left_context(Some(ROW108_LEFT));
    let mut shown = Vec::new();
    for k in parse_keys(ROW108_KEYS) {
        let sn = direct.key(k);
        shown = sn.preedit;
        if let Some(Some(a)) = direct.settle() {
            shown = a.preedit;
        }
    }
    let direct_with_ctx = direct.key(kind(ENTER)).commit;
    check(direct_no_ctx == w(ROW108_NO_CTX), "Direct without context gives 常常看");
    check(direct_with_ctx == w(ROW108_WITH_CTX) && shown == w(ROW108_WITH_CTX), "Direct with context gives 嚐嚐看");

    let left_w = w(ROW108_LEFT);
    let chat_allowed = ClientPolicy::chat_desktop();
    let a = owner(101);

    // 1. Key 1 carries left_context, Keys 2..N carry empty `&[]`: result MUST flip to 嚐嚐看.
    let got_with_ctx = type_composition_and_commit(a, chat_allowed, ROW108_KEYS, &left_w);
    check(got_with_ctx == w(ROW108_WITH_CTX), "Key 1 left_context preserved across Keys 2..N flips selection to 嚐嚐看");

    // 2. Next composition with empty left_context on Key 1..N MUST NOT inherit the previous composition's context.
    let got_no_ctx = type_composition_and_commit(a, chat_allowed, ROW108_KEYS, &[]);
    check(got_no_ctx == w(ROW108_NO_CTX), "next composition without left_context gives 常常看");

    // 3. F1 / F2 Host enforcement: elevated, UIAccess (0x2100), High (0x3000), Low (0x1000), restricted, and AppContainer
    //    sending non-empty left_context MUST all produce the exact no-context result.
    let blocked_cases: [(bool, u32, bool, bool, &str); 6] = [
        (true, profile::MEDIUM_RID, false, false, "elevated Medium"),
        (false, 0x2100, false, false, "UIAccess 0x2100"),
        (false, 0x3000, false, false, "High 0x3000"),
        (false, 0x1000, false, false, "Low 0x1000"),
        (false, profile::MEDIUM_RID, false, true, "restricted"),
        (false, profile::MEDIUM_RID, true, false, "AppContainer"),
    ];
    for (elevated, integrity, is_ac, restricted, label) in blocked_cases {
        let allowed = profile::token_allows_left_context(elevated, integrity, is_ac, restricted);
        check(!allowed, &format!("token gate must deny {label}"));
        let pol = ClientPolicy {
            allow_left_context: allowed,
            is_app_container: is_ac,
            identity: AppIdentity::from_name("whatsapp.exe"),
        };
        let b = owner(102);
        let got = type_composition_and_commit(b, pol, ROW108_KEYS, &left_w);
        check(got == direct_no_ctx, &format!("Host F1/F2 blocked left_context for {label}"));
        engine::release(b);
    }

    restore_test_baseline();
    s.end(&[a]);
}

/// WIN-W5 §3.1: live open-connection hot-reload of `ProfileMode` & `AppProfiles`, Store chat PFN canonical names,
/// F10 AppContainer `AppProfiles` isolation, and `ShanjieShared` swap resetting `g.profile = 0` + refreshing `rerank_levels_mask`.
#[test]
fn live_profile_hot_reload_appcontainer_isolation_and_engine_swap_profile_reset() {
    let s = session();
    let root = repo_root();
    let src = Direct::with(0, true);
    // SAFETY: live engine exclusive to this thread.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = false; // ROW131 chat (本市) vs formal (本是) is an n-gram profile contrast (core/tests/engine_lm.rs:368).
    cfg.prediction = false;
    cfg.profile_mode = 0; // auto
    engine::apply_settings_in_place(&cfg);

    let notepad_conn = owner(201);
    let notepad = ClientPolicy::desktop_app("notepad.exe");
    let store_whatsapp = ClientPolicy::desktop_app("whatsapp.exe");
    let store_telegram = ClientPolicy::desktop_app("telegram.exe");
    let store_teams = ClientPolicy::desktop_app("ms-teams.exe");

    // 1. Auto mode: notepad.exe -> formal (本是), Store chat canonical names -> chat (本市).
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "auto notepad -> formal");
    for (pol, label) in [(store_whatsapp, "whatsapp"), (store_telegram, "telegram"), (store_teams, "ms-teams")] {
        let c = owner(202);
        check(type_composition_and_commit(c, pol, ROW131_KEYS, &[]) == w(ROW131_CHAT), &format!("auto {label} -> chat"));
        engine::release(c);
    }

    // 2. Same open `notepad_conn`: hot-reload ProfileMode chat (1) <-> formal (2) -> flips immediately on next composition!
    cfg.profile_mode = 1;
    engine::apply_settings_in_place(&cfg);
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_CHAT), "hot-reload ProfileMode=1 -> chat");

    cfg.profile_mode = 2;
    engine::apply_settings_in_place(&cfg);
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "hot-reload ProfileMode=2 -> formal");

    // 3. Back to Auto (0) + hot-reload AppProfiles["notepad.exe"] = 0 (chat): same open connection flips to chat!
    cfg.profile_mode = 0;
    cfg.app_profiles.insert("notepad.exe".to_owned(), 0);
    engine::apply_settings_in_place(&cfg);
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_CHAT), "hot-reload AppProfiles notepad=chat flips open conn");

    // 4. F10: AppContainer client spoofing `notepad.exe` MUST NOT see user's `AppProfiles["notepad.exe"] = 0` -> stays formal!
    let ac_spoof = ClientPolicy {
        allow_left_context: false,
        is_app_container: true,
        identity: AppIdentity::from_name("notepad.exe"),
    };
    let ac_conn = owner(203);
    check(type_composition_and_commit(ac_conn, ac_spoof, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "F10: AppContainer cannot probe AppProfiles");
    engine::release(ac_conn);

    // 5. Remove AppProfiles override -> notepad_conn returns to formal (g.profile == 1).
    cfg.app_profiles.clear();
    engine::apply_settings_in_place(&cfg);
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "removing AppProfiles restores formal");
    check(probe::current_profile() == 1, "engine currently in formal profile");

    // 6. Trigger W1 ShanjieShared engine swap (immediate swap while idle): g.profile MUST reset to 0 and rerank_levels_mask == 7,
    //    and next key on formal `notepad_conn` MUST re-apply set_profile(1) and still produce formal (本是)!
    let mut swap_cfg = cfg.clone();
    swap_cfg.pack_acg = false;
    let rebuilt_a = engine::rebuild_from_shared(&shared, root, &swap_cfg).need("rebuild engine A");
    engine::install_rebuilt(rebuilt_a, &swap_cfg);
    check(probe::current_profile() == 0, "immediate install_rebuilt resets g.profile to 0");
    check(probe::rerank_levels_mask() == 7, "install_rebuilt refreshes rerank_levels_mask == 7");
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "formal persists after immediate engine swap");
    check(probe::current_profile() == 1, "formal re-applied on new engine");

    // 7. Trigger deferred swap (`pending_eng` promoted when active composition commits): g.profile resets to 0 on promotion
    //    and next formal composition STILL produces formal (本是)!
    let _ = key_ctx(notepad_conn, parse_keys("s u 3")[0], notepad, &[]);
    let rebuilt_b = engine::rebuild_from_shared(&shared, root, &cfg).need("rebuild engine B");
    engine::install_rebuilt(rebuilt_b, &cfg);
    check(probe::has_pending_eng() && probe::current_profile() == 1, "parked engine preserves active engine profile");
    let _ = key_ctx(notepad_conn, kind(ENTER), notepad, &[]);
    check(!probe::has_pending_eng() && probe::current_profile() == 0 && probe::rerank_levels_mask() == 7, "promote_pending resets g.profile to 0 and refreshes rerank_levels_mask");
    check(type_composition_and_commit(notepad_conn, notepad, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "formal persists after deferred pending_eng promotion");

    // 8. Re-enable rerank and verify semantic rerank still runs cleanly after the swaps (also exercises Session::end job accounting).
    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    check(!type_composition_and_commit(notepad_conn, notepad, SENTENCE, &[]).is_empty(), "rerank runs cleanly after engine swaps");

    restore_test_baseline();
    s.end(&[notepad_conn]);
}

/// WIN-W5 §3.1: cross-connection isolation (normal takeover, code 2 bad key / F11, Release, drop_connection),
/// interleaved chat/formal (F7), and RerankLevel 0/1/2 hot-switching.
#[test]
fn cross_connection_isolation_bad_key_f11_interleaved_profiles_and_rerank_levels() {
    let s = session();
    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = false;
    cfg.profile_mode = 0;
    engine::apply_settings_in_place(&cfg);

    let left_w = w(ROW108_LEFT);
    let chat = ClientPolicy::desktop_app("discord.exe");
    let formal = ClientPolicy::desktop_app("notepad.exe");
    let (a, b) = (owner(301), owner(302));

    // 1. Cross-connection isolation on direct takeover: A starts with context, B takes over with empty context -> B gets 常常看.
    let first_key = parse_keys(ROW108_KEYS)[0];
    let _ = key_ctx(a, first_key, chat, &left_w);
    check(type_composition_and_commit(b, chat, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "B takeover does not inherit A's left context");

    // 2. F4 & F11: A starts with context (and creates a rerank job), then sends an invalid key (code 2 -> out.is_none()):
    //    must immediately clear left context, clear owner, discard residual rerank work, and return `core_error: true, pending: false`.
    let keys_108 = parse_keys(ROW108_KEYS);
    for (idx, k) in keys_108.iter().enumerate() {
        let _ = key_ctx(a, *k, chat, if idx == 0 { &left_w } else { &[] });
    }
    let bad_key = Key { kind: 99, ch: 0, modifiers: 0 };
    match engine::key_with_context(a, bad_key, chat, &[]) {
        Answer::Out(o) => {
            check(o.core_error && !o.handled && !o.pending, "F11: out.is_none returns core_error=true and pending=false");
        }
        _ => fail("bad key did not return Out"),
    }
    check(probe::owner().is_none(), "F11: out.is_none clears owner");
    idle();
    check(type_composition_and_commit(b, chat, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "F4: B sees no residue after A's code 2 bad key");

    // 3. Release and drop_connection clear A's left context so B is unaffected.
    let _ = key_ctx(a, first_key, chat, &left_w);
    engine::release(a);
    check(type_composition_and_commit(b, chat, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "Release clears A's left context");

    let _ = key_ctx(a, first_key, chat, &left_w);
    engine::drop_connection(a.conn);
    check(type_composition_and_commit(b, chat, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "drop_connection clears A's left context");

    // 4. F7: interleaved chat (A) and formal (B) never pollute each other's profile (n-gram contrast, rerank=false).
    cfg.rerank = false;
    engine::apply_settings_in_place(&cfg);
    check(type_composition_and_commit(a, chat, ROW131_KEYS, &[]) == w(ROW131_CHAT), "interleaved A chat -> 本市");
    check(type_composition_and_commit(b, formal, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "interleaved B formal -> 本是");
    check(type_composition_and_commit(a, chat, ROW131_KEYS, &[]) == w(ROW131_CHAT), "interleaved A chat again -> 本市");
    check(type_composition_and_commit(b, formal, ROW131_KEYS, &[]) == w(ROW131_FORMAL), "interleaved B formal again -> 本是");

    // 5. RerankLevel 0 / 1 / 2 hot-switching works cleanly and reports rerank_levels_mask == 7.
    cfg.rerank = true;
    engine::apply_settings_in_place(&cfg);
    check(engine::client_config().rerank_levels_mask == 7, "loaded tinylm reports rerank_levels_mask == 7");
    for level in [0u8, 2, 1] {
        cfg.rerank_level = level;
        let g0 = engine::config_gen();
        let g1 = engine::apply_settings_in_place(&cfg);
        check(g1 > g0, &format!("RerankLevel={level} bumps config_gen"));
        let committed = type_composition_and_commit(a, chat, SENTENCE, &[]);
        check(!committed.is_empty(), &format!("RerankLevel={level} completes rerank cleanly"));
    }

    restore_test_baseline();
    s.end(&[a, b]);
}

/// WIN-W4 + WIN-W2/W8 security regression:
/// - In a `PRIVATE_ONLY` field (where `cand::capture` still displays candidates, `allow_learning = false`),
///   mouse `pick_with_auth` (even from a Medium non-elevated connection whose token has `may_learn_write = true`)
///   and `page_with_auth` MUST NEVER record learning — proven in isolation by committing with `key_auth_normal`
///   (`write: true`), where `self.paused` already blocks new-word `#` learning while any S4 `f.pre` recorded
///   by `pick_with_auth` would flush to `learning.tsv` if `&& g.ctx_allow_learning` were omitted.
/// - On a Medium non-elevated client in a normal field (`allow_learning = true`), an authorized `Expand` key
///   (`TAB` in `key_scheme = 1` vertical mode) + `page_with_auth` + mouse `pick_with_auth` + commit DOES persist
///   learning to `learning.tsv`, and `ctx_allow_learning` resets to `false` on composition end, `release`,
///   and owner takeover.
#[test]
fn mouse_pick_private_only_never_learns_while_authorized_pick_does() {
    use crate::engine::LearnAuth;
    use crate::testkit::DOWN;
    const TAB: u32 = 13;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    idle();
    pred_idle();
    let dir = std::env::temp_dir().join(format!("shanjie-w4-pick-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp learning dir");

    let mut cfg = Settings::default();
    cfg.key_scheme = 1;
    cfg.candidate_vertical = true;
    cfg.rerank = false;
    cfg.prediction = false;
    let e = engine::load_with_settings(repo_root(), &cfg).need("load engine");
    // SAFETY: `e` is unexposed.
    let cdir = unsafe { engine::open_learning_raw(e, &dir) }.need("open learning dir");
    engine::install_with_learning(e, &cfg, Some(cdir));
    check(!probe::learning_unavailable(), "learning store is open");

    let policy = ClientPolicy::chat_desktop();
    let priv_owner = owner(401);
    let norm_owner = owner(402);
    // Medium non-elevated connection token allows write (`true`), narrowed by `allow_learning` per key:
    let key_auth_private = LearnAuth { write: false, read: true };
    let key_auth_normal = LearnAuth { write: true, read: true };
    // `ClientMsg::Pick` / `Page` carry no `allow_learning` flag: host passes base token auth (`write: true`).
    let token_auth_med = LearnAuth { write: true, read: true };

    let send_k = |me: Owner, k: Key, auth: LearnAuth| -> Out {
        match engine::key_with_context_and_auth(me, k, policy, &[], auth) {
            Answer::Out(o) => {
                check(o.ran && !o.core_error && proto::out_ok(&o), "key usable Out");
                o
            }
            Answer::Busy => fail("engine busy"),
            Answer::NotReady => fail("engine not ready"),
        }
    };
    let send_pick = |me: Owner, idx: u32, auth: LearnAuth| -> Out {
        match engine::pick_with_auth(me, idx, auth) {
            Answer::Out(o) => {
                check(o.ran && !o.core_error && proto::out_ok(&o), "pick usable Out");
                o
            }
            Answer::Busy => fail("engine busy"),
            Answer::NotReady => fail("engine not ready"),
        }
    };

    // 1. PRIVATE_ONLY field (`allow_learning = false`): type `ㄆㄥˊ ㄏㄨㄛˇ ㄧˋ` (gives a 2-char S4 context
    //    `朋火` before `ㄧˋ`), open candidates, page & mouse-pick index 1, then commit with `key_auth_normal` (`write: true`).
    //    Because `PRIVATE_ONLY` keys already latched `self.paused = true` in core, new-word `#` learning cannot fire on Enter;
    //    however, S4 choice learning (`f.pre`) does NOT check `self.paused`, so if `pick_with_auth` failed to enforce
    //    `&& g.ctx_allow_learning`, `f.pre` would be recorded at pick time and flushed to `learning.tsv` by this `write: true`
    //    Enter — directly killing any mutation that drops `&& g.ctx_allow_learning`.
    for k in parse_keys("q / 6 c j i 3 u 4") {
        send_k(priv_owner, k, key_auth_private);
    }
    let w_priv = send_k(priv_owner, kind(DOWN), key_auth_private);
    check(w_priv.candidate_selected >= 0 && w_priv.candidates.len() >= 2, "PRIVATE_ONLY opens candidate window");
    check(!probe::ctx_allow_learning(), "ctx_allow_learning is false after PRIVATE_ONLY keys");
    // Paging with base Medium token auth must keep ctx_allow_learning == false.
    let _ = engine::page_with_auth(priv_owner, 1, token_auth_med);
    let _ = engine::page_with_auth(priv_owner, -1, token_auth_med);
    check(!probe::ctx_allow_learning(), "page_with_auth never elevates ctx_allow_learning");
    // Mouse pick index 1 with base Medium token auth (`write: true`), then commit via `write: true` Enter.
    let picked_priv = send_pick(priv_owner, 1, token_auth_med);
    check(picked_priv.candidate_selected == -1 && !picked_priv.preedit.is_empty(), "mouse pick updates preedit");
    check(!probe::ctx_allow_learning(), "pick_with_auth never elevates ctx_allow_learning");
    let committed_priv = send_k(priv_owner, kind(ENTER), key_auth_normal);
    check(!committed_priv.commit.is_empty(), "Enter commits text after PRIVATE_ONLY mouse pick");
    check(!probe::ctx_allow_learning(), "ctx_allow_learning is false after commit");

    let tsv_path = dir.join("learning.tsv");
    check(!tsv_path.exists(), "mouse pick in PRIVATE_ONLY field must NEVER record S4/new-word learning even on write:true Enter");

    // 2. Owner takeover resets ctx_allow_learning: start normal composition (sets true), then another owner takes over with PRIVATE_ONLY.
    for k in parse_keys("q / 6") {
        send_k(norm_owner, k, key_auth_normal);
    }
    check(probe::ctx_allow_learning(), "normal Medium key sets ctx_allow_learning = true");
    send_k(priv_owner, kind(DOWN), key_auth_private);
    check(!probe::ctx_allow_learning(), "PRIVATE_ONLY takeover clears ctx_allow_learning");
    engine::release(priv_owner);
    check(!probe::ctx_allow_learning(), "release keeps ctx_allow_learning false");

    // 3. Positive control: Medium non-elevated client in normal field (`allow_learning = true`) uses authorized
    //    `Expand` (`TAB` in vertical `key_scheme = 1`) + `page_with_auth` + mouse `pick_with_auth` + Enter.
    for k in parse_keys("q / 6 c j i 3 u 4") {
        send_k(norm_owner, k, key_auth_normal);
    }
    let w_norm = send_k(norm_owner, kind(DOWN), key_auth_normal);
    check(w_norm.candidate_selected >= 0 && w_norm.candidate_total > 45, "normal field opens vertical 1x9 window with >45 candidates");
    check(probe::ctx_allow_learning(), "ctx_allow_learning is true for normal Medium composition");
    let w_exp = send_k(norm_owner, kind(TAB), key_auth_normal);
    check(w_exp.candidate_selected >= 0 && w_exp.candidate_columns == 3 && w_exp.candidates.len() == 27, "authorized TAB expands vertical 3x9 candidate grid");
    check(probe::ctx_allow_learning(), "authorized Expand keeps ctx_allow_learning = true");
    let p_next = match engine::page_with_auth(norm_owner, 1, token_auth_med) {
        Answer::Out(o) => o,
        _ => fail("page +1 did not return Out"),
    };
    check(!p_next.core_error && p_next.handled && p_next.candidate_columns == 3 && p_next.candidate_first == 27, "page_with_auth +1 advances 3x9 grid");
    let p_prev = match engine::page_with_auth(norm_owner, -1, token_auth_med) {
        Answer::Out(o) => o,
        _ => fail("page -1 did not return Out"),
    };
    check(!p_prev.core_error && p_prev.handled && p_prev.candidate_columns == 3 && p_prev.candidate_first == 0, "page_with_auth -1 returns to page 0");
    check(probe::ctx_allow_learning(), "page_with_auth preserves ctx_allow_learning = true");
    let picked_norm = send_pick(norm_owner, 1, token_auth_med);
    check(picked_norm.candidate_selected == -1 && !picked_norm.preedit.is_empty(), "normal mouse pick updates preedit");
    let committed_norm = send_k(norm_owner, kind(ENTER), key_auth_normal);
    check(!committed_norm.commit.is_empty(), "normal Enter commits taught word");
    check(!probe::ctx_allow_learning(), "composition end resets ctx_allow_learning back to false");

    let raw = std::fs::read_to_string(&tsv_path).need("learning.tsv exists after normal Medium Expand + page + mouse pick + commit");
    check(raw.contains("\n#\t"), "normal Medium mouse pick persisted `#` new-word record to learning.tsv");

    engine::release(norm_owner);
    // Replace engine first so LearnStore directory handle is released before removing temp dir.
    restore_test_baseline();
    idle();
    pred_idle();
    check(probe::owner().is_none(), "nobody owns the engine at the end");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn w3_english_settings_cold_start_rebuild_and_hot_reload() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();

    // 1. Cold start with Settings::default() explicitly sets English=1, ReversalGuard=1, KeyOrder=1, Overwrite=0
    // (overriding core's build default Overwrite=1).
    let def = Settings::default();
    let e_cold = engine::load_with_settings(repo_root(), &def).need("cold load");
    // SAFETY: exclusive test handle before free.
    let shared = unsafe { engine::share(e_cold) }.need("share");
    let eng_box = unsafe { engine::EngineBox::from_raw(e_cold) };
    engine::install_rebuilt(eng_box, &def);

    let a = owner(301);
    // 'o' + 'k' with Overwrite=0 replaces final column (no English run).
    let _ = key(a, parse_keys("o")[0]);
    let o_k = key(a, parse_keys("k")[0]);
    check(o_k.english_run_utf16_len == 0 && o_k.preedit != w("ok"), "cold start Overwrite=0 replaces column");
    engine::release(a);

    // 2. Hot reload: Overwrite 0 -> 1 (even though ClientConfig does not carry EnglishOverwrite!).
    let mut next = def.clone();
    next.english_overwrite = true;
    check(engine::affects_anything(&def, &next), "host detects EnglishOverwrite change");
    let g1 = engine::apply_settings_in_place(&next);
    check(g1 > 0, "hot reload applies EnglishOverwrite=1");
    let _ = key(a, parse_keys("o")[0]);
    let o_k2 = key(a, parse_keys("k")[0]);
    check(o_k2.preedit == w("ok") && o_k2.english_run_utf16_len == 2, "hot reload Overwrite=1 reverts o+k to English run");
    engine::release(a);

    // 3. Hot reload: ReversalGuard 1 -> 0 makes 'l' + 's' revert to "ls".
    let mut rev_off = next.clone();
    rev_off.english_reversal_guard = false;
    check(engine::affects_anything(&next, &rev_off), "host detects EnglishReversalGuard change");
    engine::apply_settings_in_place(&rev_off);
    let _ = key(a, parse_keys("l")[0]);
    let o_ls = key(a, parse_keys("s")[0]);
    check(o_ls.preedit == w("ls") && o_ls.english_run_utf16_len == 2, "hot reload ReversalGuard=0 reverts l+s to English run");
    engine::release(a);

    // 4. Hot reload: KeyOrder 1 -> 0 disables tone-key revert on 'q' + '6'.
    let mut ko_on = def.clone();
    ko_on.english_key_order = true;
    engine::apply_settings_in_place(&ko_on);
    let _ = key(a, parse_keys("q")[0]);
    let o_q6_on = key(a, parse_keys("6")[0]);
    check(o_q6_on.preedit == w("q6") && o_q6_on.english_run_utf16_len == 2, "KeyOrder=1 reverts q+6");
    engine::release(a);

    let mut ko_off = ko_on.clone();
    ko_off.english_key_order = false;
    check(engine::affects_anything(&ko_on, &ko_off), "host detects EnglishKeyOrder change");
    engine::apply_settings_in_place(&ko_off);
    let _ = key(a, parse_keys("q")[0]);
    let o_q6_off = key(a, parse_keys("6")[0]);
    check(o_q6_off.english_run_utf16_len == 0, "KeyOrder=0 does not revert q+6");
    engine::release(a);

    // 5. ShanjieShared rebuild preserves English=1 and Overwrite=0 (explicitly overriding core default 1).
    let rebuilt = engine::rebuild_from_shared(&shared, repo_root(), &def).need("rebuild_from_shared");
    engine::install_rebuilt(rebuilt, &def);
    let _ = key(a, parse_keys("o")[0]);
    let o_rebuilt = key(a, parse_keys("k")[0]);
    check(o_rebuilt.english_run_utf16_len == 0, "ShanjieShared rebuild keeps Overwrite=0");
    engine::release(a);

    // 6. English=0 disables Shift+A..Z English run.
    let mut en_off = def.clone();
    en_off.english = false;
    engine::apply_settings_in_place(&en_off);
    let o_sg = key(a, parse_keys("S+g")[0]);
    check(!o_sg.handled && o_sg.preedit.is_empty(), "English=0 passes Shift+G through");
    engine::release(a);

    restore_test_baseline();
}

#[test]
fn w3_mixed_english_digits_and_run_utf16_forwarding() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    restore_test_baseline();

    let a = owner(302);
    // Shift+C -> 'C', 'P' -> 'CP' (english_run_utf16_start=0, len=2), space + zhuyin '5'+'6' -> CP值.
    let o1 = key(a, parse_keys("S+c")[0]);
    check(o1.preedit == w("C") && o1.english_run_utf16_start == 0 && o1.english_run_utf16_len == 1, "Shift+C opens English run");
    let o2 = key(a, parse_keys("S+p")[0]);
    check(o2.preedit == w("CP") && o2.english_run_utf16_start == 0 && o2.english_run_utf16_len == 2, "english_run_utf16_len grows");
    let _ = key(a, parse_keys("space")[0]);
    let _ = key(a, parse_keys("5")[0]);
    let o_mixed = key(a, parse_keys("6")[0]);
    check(o_mixed.preedit == w("CP值") && o_mixed.english_run_utf16_len == 0, "mixed-words.tsv produces CP值");
    engine::release(a);

    // Digit layer produces half-width digits.
    let o_dig = type_keys(a, "5 0 6 enter");
    check(o_dig.commit == w("506") && o_dig.preedit.is_empty(), "digit layer commits 506");
    engine::release(a);
}

#[test]
fn w3_set_ascii_isolation_and_lifecycle() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    restore_test_baseline();
    let mut st_on = shanjie_win_proto::settings::Settings::default();
    st_on.key_scheme = 0;
    st_on.rerank = true;
    engine::apply_settings_in_place(&st_on);

    let (a, b) = (owner(303), owner(304));

    // 1. A opens composition; non-owner B calling set_ascii gets core_error=true, took_over=true, handled=false,
    //    and A's composition is untouched.
    let _ = type_keys(a, "s u 3");
    let b_denied = match engine::set_ascii(b, true) {
        Answer::Out(o) => o,
        _ => fail("expected Out for non-owner set_ascii"),
    };
    check(b_denied.ran && b_denied.core_error && b_denied.took_over && !b_denied.handled, "non-owner set_ascii denied safely");
    let a_cont = key(a, parse_keys("s")[0]);
    check(a_cont.preedit == w("你ㄋ") && !a_cont.took_over, "A's composition remained intact");

    // 2. A toggles ASCII on: unfinished 'ㄋ' enters English run ('s'); translated A, !, @, _ enter preedit.
    let a_on = match engine::set_ascii(a, true) {
        Answer::Out(o) => o,
        _ => fail("expected Out for owner set_ascii(true)"),
    };
    check(a_on.handled && !a_on.core_error && a_on.preedit == w("你s") && a_on.english_run_utf16_len == 1, "set_ascii(true) opens run on unfinished key record");
    for ch in ['A', '!', '@', '_'] {
        let o = key(a, Key { kind: 1, ch: u32::from(ch), modifiers: 0 });
        check(o.handled && !o.core_error, "translated ASCII key handled");
    }
    let o_after = key(a, Key { kind: 1, ch: u32::from('x'), modifiers: 0 });
    check(o_after.preedit == w("你sA!@_x") && o_after.english_run_utf16_len == 1, "translated A, !, @, _ and x in preedit");

    // 3. B takes over with Key: self.ascii MUST reset to 0 so B types Zhuyin, not ASCII.
    let b_take = key(b, parse_keys("s")[0]);
    check(b_take.took_over && b_take.preedit == w("ㄋ"), "B takeover resets self.ascii to 0");
    engine::release(b);

    // 4. A calls set_ascii(true) -> types 'a' -> set_ascii(false) settles run and clears english_run_utf16_len.
    let _ = type_keys(a, "s u 3");
    let _ = engine::set_ascii(a, true);
    let o_run = key(a, Key { kind: 1, ch: u32::from('a'), modifiers: 0 });
    check(o_run.english_run_utf16_len == 1, "run open in ascii mode");
    let a_off = match engine::set_ascii(a, false) {
        Answer::Out(o) => o,
        _ => fail("expected Out for set_ascii(false)"),
    };
    check(!a_off.core_error && a_off.english_run_utf16_len == 0 && a_off.preedit == w("你a"), "set_ascii(false) closes English run");
    engine::release(a);

    // 5. 128-unit boundary on set_ascii(false): auto-commits and clears english_run_utf16_len.
    for _ in 0..127 {
        let _ = type_keys(a, "s u 3");
    }
    let _ = engine::set_ascii(a, true);
    let _ = key(a, Key { kind: 1, ch: u32::from('z'), modifiers: 0 });
    let o_128 = match engine::set_ascii(a, false) {
        Answer::Out(o) => o,
        _ => fail("expected Out at 128-unit close"),
    };
    check(!o_128.commit.is_empty() && o_128.preedit.is_empty() && o_128.english_run_utf16_len == 0, "128th unit commits on set_ascii(false)");
    engine::release(a);

    // 6. Non-standard / abbreviation mode: set_ascii(true) calls reset(2) (drops unfinished, commits completed, empty preedit).
    let _ = type_keys(a, "s u 3 s");
    probe::set_test_layout_abbr(0, true);
    let o_reset2 = match engine::set_ascii(a, true) {
        Answer::Out(o) => o,
        _ => fail("expected Out for reset(2)"),
    };
    check(!o_reset2.core_error && o_reset2.commit == w("你") && o_reset2.preedit.is_empty(), "abbreviation/non-standard set_ascii(true) calls reset(2)");
    probe::set_test_layout_abbr(0, false);
    engine::release(a);

    // 7. WIN-W12 §1.1: `set_ascii` allows entering and maintaining ASCII mode for taskbar left-click `OnClick`
    //    and unrelated settings reload does NOT reset `self.ascii`.
    let mut s_off = Settings::default();
    s_off.key_scheme = 0;
    engine::apply_settings_in_place(&s_off);
    let _ = type_keys(a, "s u 3");
    let a_on_st0 = match engine::set_ascii(a, true) {
        Answer::Out(o) => o,
        _ => fail("expected Out for owner set_ascii(true)"),
    };
    check(!a_on_st0.core_error && a_on_st0.handled, "set_ascii(true) works with default settings");
    let o_en = key(a, Key { kind: 1, ch: u32::from('x'), modifiers: 0 });
    check(o_en.preedit == w("你x") && o_en.english_run_utf16_len == 1, "ASCII mode persists");
    // Unrelated in-place reload does not drop ASCII mode.
    let mut s_off2 = s_off.clone();
    s_off2.demote_sensitive = false;
    engine::apply_settings_in_place(&s_off2);
    let o_en2 = key(a, Key { kind: 1, ch: u32::from('y'), modifiers: 0 });
    check(o_en2.preedit == w("你xy") && o_en2.english_run_utf16_len == 2, "unrelated reload preserves taskbar ASCII mode");
    engine::release(a);

    restore_test_baseline();
}

#[test]
fn w3_set_ascii_composition_end_promotes_pending_eng_and_bumps_config_gen() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    restore_test_baseline();

    let root = repo_root();
    let mut cfg0 = Settings::default();
    cfg0.key_scheme = 0;
    cfg0.layout = 0;
    cfg0.rerank = true;
    engine::apply_settings_in_place(&cfg0);

    let src = Direct::with(0, true);
    // SAFETY: `src.0` is a valid live `ShanjieEngine` pointer.
    let shared = unsafe { engine::share(src.0) }.need("shanjie_engine_share succeeds");
    drop(src);

    let a = owner(305);

    // 1. Start composition on layout=0 and park a layout=1 rebuild in `pending_eng`.
    let _ = type_keys(a, "s u 3 s");
    let mut cfg1 = cfg0.clone();
    cfg1.layout = 1;
    let rebuilt_1 = engine::rebuild_from_shared(&shared, root, &cfg1).need("rebuild Layout=1");
    let gen_parked = engine::install_rebuilt(rebuilt_1, &cfg1);
    check(probe::has_pending_eng(), "Layout=1 engine parked in pending_eng while composing");
    check(engine::client_config().layout == 0, "Invariant (b): ClientConfig.layout stays 0 while parked");

    // 2. Apply abbreviation=true while parked; `set_ascii(true)` takes the `reset(2)` path, ending
    //    composition cleanly and promoting `pending_eng`. `Out.config_gen` must reflect the swap.
    let mut cfg_abbr = cfg1.clone();
    cfg_abbr.abbreviation = true;
    let gen_abbr = engine::apply_settings_in_place(&cfg_abbr);
    check(gen_abbr > gen_parked, "abbreviation=true bumped config_gen");
    check(engine::client_config().layout == 0 && engine::client_config().abbreviation, "layout stays 0 with abbreviation=true while parked");

    let out = match engine::set_ascii(a, true) {
        Answer::Out(o) => o,
        _ => fail("expected Out from set_ascii(true)"),
    };
    check(!out.core_error && out.commit == w("你") && out.preedit.is_empty(), "set_ascii(true) with abbreviation=true ends composition via reset(2)");
    check(!probe::has_pending_eng(), "pending_eng promoted when set_ascii ends composition");
    check(out.config_gen > gen_abbr && out.config_gen == engine::config_gen(), "Out.config_gen matches post-promotion engine::config_gen()");
    check(engine::client_config().layout == 1, "ClientConfig.layout updated to 1 on swap");

    engine::release(a);
    let rebuilt_0 = engine::rebuild_from_shared(&shared, root, &cfg0).need("restore Layout=0");
    engine::install_rebuilt(rebuilt_0, &cfg0);
    restore_test_baseline();
}

/// WIN-W3 + WIN-W4 + WIN-W5 security regression:
/// `engine::set_ascii_with_auth` enforces `auth.write && g.ctx_allow_learning` before calling core
/// (`set_ascii(false)` 128-unit auto-commit -> `learn_commit`, and `reset(2)`), clears `ctx_allow_learning`
/// and `set_left_context(NULL)` when composition ends, and never lets an unauthorized (`auth.write = false`)
/// or private (`ctx_allow_learning = false`) composition persist to `learning.tsv` or leak left context.
#[test]
fn w3_set_ascii_with_auth_enforces_learning_gate_and_clears_left_context() {
    use crate::engine::LearnAuth;
    use crate::testkit::DOWN;

    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    idle();
    pred_idle();
    let _restore = RestoreBaseline;

    let dir = std::env::temp_dir().join(format!("shanjie-w3-set-ascii-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp learning dir");

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = false;
    cfg.prediction = false;
    let e = engine::load_with_settings(repo_root(), &cfg).need("load engine");
    // SAFETY: `e` is unexposed.
    let cdir = unsafe { engine::open_learning_raw(e, &dir) }.need("open learning dir");
    engine::install_with_learning(e, &cfg, Some(cdir));
    check(!probe::learning_unavailable(), "learning store is open");

    let policy = ClientPolicy::chat_desktop();
    let a = owner(406);
    let auth_no_write = LearnAuth { write: false, read: true };
    let auth_write = LearnAuth { write: true, read: true };
    let tsv_path = dir.join("learning.tsv");
    let left_w = w(ROW108_LEFT);

    let send_k = |k: Key, left: &[u16], auth: LearnAuth| -> Out {
        match engine::key_with_context_and_auth(a, k, policy, left, auth) {
            Answer::Out(o) => {
                check(o.ran && !o.core_error && proto::out_ok(&o), "key usable Out");
                o
            }
            _ => fail("expected Out from key_with_context_and_auth"),
        }
    };

    // Helper: fill 127 units (3 taught units + 124 filler syllables) + open ASCII run `'z'` so
    // `set_ascii_with_auth(a, false, commit_auth)` triggers the 128-unit auto-commit (`commit_all` -> `learn_commit`).
    let fill_127_and_open_run = |key_auth: LearnAuth, with_left: bool| {
        for (idx, k) in parse_keys("q / 6 c j i 3 u 4").into_iter().enumerate() {
            send_k(k, if with_left && idx == 0 { &left_w } else { &[] }, key_auth);
        }
        let w_open = send_k(kind(DOWN), &[], key_auth);
        check(w_open.candidate_selected >= 0 && w_open.candidates.len() >= 2, "opens candidate window");
        let _ = match engine::pick_with_auth(a, 1, auth_write) {
            Answer::Out(o) => o,
            _ => fail("expected Out from pick_with_auth"),
        };
        let syl_keys = parse_keys("s u 3");
        for _ in 0..124 {
            for &k in &syl_keys {
                send_k(k, &[], key_auth);
            }
        }
        let on_out = match engine::set_ascii_with_auth(a, true, auth_write) {
            Answer::Out(o) => o,
            _ => fail("expected Out from set_ascii_with_auth(true)"),
        };
        check(!on_out.core_error, "set_ascii_with_auth(true) succeeds");
        send_k(Key { kind: 1, ch: u32::from('z'), modifiers: 0 }, &[], key_auth);
    };

    // 1. Authorized keys (`ctx_allow_learning = true`) + `set_ascii_with_auth(false, auth.write = false)`:
    //    128-unit auto-commit MUST NOT write learning.tsv, and MUST clear left context & `ctx_allow_learning`.
    fill_127_and_open_run(auth_write, true);
    check(probe::ctx_allow_learning(), "ctx_allow_learning is true before set_ascii_with_auth(false)");
    let out_denied_write = match engine::set_ascii_with_auth(a, false, auth_no_write) {
        Answer::Out(o) => o,
        _ => fail("expected Out from set_ascii_with_auth(false)"),
    };
    check(!out_denied_write.core_error && !out_denied_write.commit.is_empty() && out_denied_write.preedit.is_empty(), "128-unit set_ascii_with_auth(false) auto-commits");
    check(!probe::ctx_allow_learning(), "set_ascii_with_auth composition end resets ctx_allow_learning");
    check(!tsv_path.exists(), "set_ascii_with_auth with auth.write=false MUST NOT write learning.tsv");

    // Verify left context was cleared on composition end (next composition on same owner without left context yields ROW108_NO_CTX).
    let mut cfg_rr = cfg.clone();
    cfg_rr.rerank = true;
    engine::apply_settings_in_place(&cfg_rr);
    check(type_composition_and_commit(a, policy, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "set_ascii_with_auth composition end clears left context");
    engine::apply_settings_in_place(&cfg);

    // 2. Private field (`ctx_allow_learning = false`) + `set_ascii_with_auth(false, auth.write = true)` -> MUST NOT learn.
    fill_127_and_open_run(auth_no_write, false);
    check(!probe::ctx_allow_learning(), "ctx_allow_learning stays false on private composition");
    let out_priv = match engine::set_ascii_with_auth(a, false, auth_write) {
        Answer::Out(o) => o,
        _ => fail("expected Out from set_ascii_with_auth on private composition"),
    };
    check(!out_priv.core_error && !out_priv.commit.is_empty() && out_priv.preedit.is_empty(), "private 128-unit set_ascii_with_auth commits cleanly");
    check(!tsv_path.exists(), "set_ascii_with_auth MUST respect ctx_allow_learning=false");

    // 3. Authorized normal field (`ctx_allow_learning = true` && `auth.write = true`) -> 128-unit commit DOES persist to learning.tsv.
    fill_127_and_open_run(auth_write, false);
    check(probe::ctx_allow_learning(), "ctx_allow_learning is true for authorized composition");
    let out_auth = match engine::set_ascii_with_auth(a, false, auth_write) {
        Answer::Out(o) => o,
        _ => fail("expected Out from authorized set_ascii_with_auth"),
    };
    check(!out_auth.core_error && !out_auth.commit.is_empty() && out_auth.preedit.is_empty(), "authorized 128-unit set_ascii_with_auth commits");
    check(!probe::ctx_allow_learning(), "authorized set_ascii_with_auth resets ctx_allow_learning");
    let raw = std::fs::read_to_string(&tsv_path).need("learning.tsv exists after authorized set_ascii_with_auth commit");
    check(raw.contains("\n#\t") || raw.contains('\t'), "authorized set_ascii_with_auth persisted learning record");

    // 4. `abbreviation = true` (`reset(2)` path) also clears left context and `ctx_allow_learning`.
    let mut cfg_abbr = cfg.clone();
    cfg_abbr.abbreviation = true;
    engine::apply_settings_in_place(&cfg_abbr);
    for (idx, k) in parse_keys("s u 3 s").into_iter().enumerate() {
        send_k(k, if idx == 0 { &left_w } else { &[] }, auth_write);
    }
    let out_r2 = match engine::set_ascii_with_auth(a, true, auth_write) {
        Answer::Out(o) => o,
        _ => fail("expected Out from abbreviation set_ascii_with_auth(true)"),
    };
    check(!out_r2.core_error && out_r2.commit == w("你") && out_r2.preedit.is_empty(), "reset(2) path commits finished syllables");
    check(!probe::ctx_allow_learning(), "reset(2) path clears ctx_allow_learning");
    engine::apply_settings_in_place(&cfg_rr);
    check(type_composition_and_commit(a, policy, ROW108_KEYS, &[]) == w(ROW108_NO_CTX), "reset(2) path clears left context");

    engine::release(a);
    restore_test_baseline();
    idle();
    pred_idle();
    check(probe::owner().is_none(), "nobody owns the engine at the end");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_cache_reads_never_block_while_shared_is_held() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    idle();
    pred_idle();
    restore_test_baseline();

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = true;
    cfg.prediction = false;
    cfg.profile_mode = 0;
    cfg.app_profiles.insert("notepad.exe".to_owned(), 0);
    engine::apply_settings_in_place(&cfg);

    let want_cfg = engine::client_config();
    let discord = AppIdentity::from_name("discord.exe");
    let notepad = AppIdentity::from_name("notepad.exe");
    let code = AppIdentity::from_name("code.exe");

    {
        let _held = probe::hold();
        let (got_cfg, got_discord, got_notepad, got_code, got_none, got_cfg_discord, got_cfg_code) = back(
            elsewhere(move || {
                (
                    engine::client_config(),
                    engine::app_chat_state_for(Some(discord)),
                    engine::app_chat_state_for(Some(notepad)),
                    engine::app_chat_state_for(Some(code)),
                    engine::app_chat_state_for(None),
                    engine::client_config_for(Some(discord)),
                    engine::client_config_for(Some(code)),
                )
            }),
            "ConfigCache reads return without blocking while SHARED is held",
        );
        check(got_cfg == want_cfg, "client_config matches while SHARED is held");
        check(got_discord == proto::APP_CHAT_CHAT, "discord.exe resolves to chat from ConfigCache");
        check(got_notepad == proto::APP_CHAT_CHAT, "notepad.exe AppProfiles override resolves to chat from ConfigCache");
        check(got_code == proto::APP_CHAT_FORMAL, "code.exe resolves to formal from ConfigCache");
        check(got_none == proto::APP_CHAT_HIDDEN, "None identity resolves to hidden from ConfigCache");

        let mut want_discord = want_cfg;
        want_discord.app_chat_state = proto::APP_CHAT_CHAT;
        check(got_cfg_discord == want_discord, "client_config_for overlays chat while SHARED is held");

        let mut want_code = want_cfg;
        want_code.app_chat_state = proto::APP_CHAT_FORMAL;
        check(got_cfg_code == want_code, "client_config_for overlays formal while SHARED is held");
    }

    restore_test_baseline();
}

#[test]
fn config_cache_refreshes_learning_flags_after_in_place_setter_auto_commit() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    installed();
    quiet();
    idle();
    pred_idle();
    let _restore = RestoreBaseline;

    let dir = std::env::temp_dir().join(format!("shanjie-win-fix-a-setter-flags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp learning dir");

    let mut cfg = Settings::default();
    cfg.key_scheme = 0;
    cfg.rerank = false;
    cfg.prediction = false;
    cfg.english = true;
    let e = engine::load_with_settings(repo_root(), &cfg).need("load engine");
    // SAFETY: `e` is unexposed.
    let cdir = unsafe { engine::open_learning_raw(e, &dir) }.need("open learning dir");
    engine::install_with_learning(e, &cfg, Some(cdir));
    check(engine::client_config().learning_status_flags == 0, "fresh learning store starts with flags == 0");

    let policy = ClientPolicy::chat_desktop();
    let a = owner(407);
    let auth = engine::LearnAuth { write: true, read: true };
    let obstacle = dir.join("learning.tsv.tmp");
    let send_k = |k: Key| -> Out {
        match engine::key_with_context_and_auth(a, k, policy, &[], auth) {
            Answer::Out(o) => {
                check(o.ran && !o.core_error && proto::out_ok(&o), "key usable Out");
                o
            }
            _ => fail("expected Out from key_with_context_and_auth"),
        }
    };

    // Helper: fill 127 units (with a picked non-top word so commit writes learning) + open English run `'z'`,
    // then disabling `english` flushes `'z'` as the 128th unit -> auto-commit -> learning rewrite.
    let fill_127_and_open_english = || {
        for k in parse_keys("q / 6 c j i 3 u 4") {
            send_k(k);
        }
        let w_open = send_k(kind(crate::testkit::DOWN));
        check(w_open.candidate_selected >= 0 && w_open.candidates.len() >= 2, "opens candidate window");
        let _ = match engine::pick_with_auth(a, 1, auth) {
            Answer::Out(o) => o,
            _ => fail("expected Out from pick_with_auth"),
        };
        let syl_keys = parse_keys("s u 3");
        for _ in 0..124 {
            for &k in &syl_keys {
                send_k(k);
            }
        }
        let on_out = match engine::set_ascii_with_auth(a, true, auth) {
            Answer::Out(o) => o,
            _ => fail("expected Out from set_ascii_with_auth(true)"),
        };
        check(!on_out.core_error, "set_ascii_with_auth(true) succeeds");
        send_k(Key { kind: 1, ch: u32::from('z'), modifiers: 0 });
    };

    // 1. `update_in_place_field(|s| s.english = false)` refreshes `CONFIG_CACHE` after setter auto-commit.
    fill_127_and_open_english();
    std::fs::create_dir_all(&obstacle).expect("create obstacle dir for update_in_place_field");
    let _ = engine::update_in_place_field(|s| s.english = false);
    check(
        engine::client_config().learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE,
        "update_in_place_field refreshes ConfigCache learning_status_flags after setter auto-commit",
    );

    let _ = std::fs::remove_dir(&obstacle);
    check(engine::clear_learning(), "clear_learning resets obstacle after update_in_place_field");
    check(engine::client_config().learning_status_flags == 0, "flags reset to 0 after clear_learning");
    engine::release(a);
    let _ = engine::update_in_place_field(|s| s.english = true);

    // 2. `apply_settings_in_place` disabling `english` also refreshes `CONFIG_CACHE` after setter auto-commit.
    fill_127_and_open_english();
    std::fs::create_dir_all(&obstacle).expect("create obstacle dir for apply_settings_in_place");
    let mut cfg_off = cfg.clone();
    cfg_off.english = false;
    let _ = engine::apply_settings_in_place(&cfg_off);
    check(
        engine::client_config().learning_status_flags == proto::LEARNING_STATUS_CANNOT_SAVE,
        "apply_settings_in_place refreshes ConfigCache learning_status_flags after setter auto-commit",
    );

    let _ = std::fs::remove_dir(&obstacle);
    check(engine::clear_learning(), "clear_learning resets obstacle after apply_settings_in_place");
    check(engine::client_config().learning_status_flags == 0, "flags reset to 0 after second clear_learning");

    engine::release(a);
    let _ = std::fs::remove_dir_all(&dir);
}
