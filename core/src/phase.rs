//! Measurement only (cargo feature `phase-timing`, off in every shipping build): per-phase wall time of `Engine::key`, split by whether the key ran a
//! decode (a key that completes a syllable, or otherwise changes the composition) or not. `shanjie-replay` prints `report()` to stderr at the end.
use std::cell::RefCell;
use std::time::Instant;

pub const KEY: usize = 0;
pub const DISPATCH: usize = 1;
pub const REFRESH: usize = 2;
pub const DECODE: usize = 3;
pub const SOURCES: usize = 4;
pub const POOL: usize = 5;
pub const JOB: usize = 6;
pub const CAP: usize = 7;
pub const PRED: usize = 8;
pub const N: usize = 9;
const NAMES: [&str; N] = ["key", "dispatch", "refresh_lm", "decode", "sources", "pool", "job", "cap", "pred"];

#[derive(Default)]
struct Acc {
    cur: [u64; N],
    decoded: bool,
    keys: [u64; 2],
    ns: [[u64; N]; 2],
}

thread_local! { static ACC: RefCell<Acc> = RefCell::new(Acc::default()); }

pub struct Span(usize, Instant);

pub fn span(id: usize) -> Span {
    Span(id, Instant::now())
}

impl Drop for Span {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        ACC.with(|a| a.borrow_mut().cur[self.0] += ns);
    }
}

/// A decode ran during this key.
pub fn decoded() {
    ACC.with(|a| a.borrow_mut().decoded = true);
}

/// Closes the key: its phases go to the class "decoded" or "other".
pub fn key_end() {
    ACC.with(|a| {
        let a = &mut *a.borrow_mut();
        let c = a.decoded as usize;
        a.keys[c] += 1;
        for i in 0..N {
            a.ns[c][i] += a.cur[i];
        }
        a.cur = [0; N];
        a.decoded = false;
    });
}

pub fn report() -> String {
    ACC.with(|a| {
        let a = a.borrow();
        let mut s = String::new();
        for (c, name) in ["other", "decoded"].iter().enumerate() {
            s += &format!("phase class={name} keys={}", a.keys[c]);
            for i in 0..N {
                s += &format!(" {}_ms={:.1}", NAMES[i], a.ns[c][i] as f64 / 1e6);
            }
            s += "\n";
        }
        s
    })
}

// Startup laps (`Engine::new_with_packs`, `Engine::load_lm`): `lap(name)` records the time since the last `lap` or `lap_reset` on this thread.
thread_local! { static LAPS: RefCell<(Option<Instant>, Vec<(&'static str, f64)>)> = const { RefCell::new((None, Vec::new())) }; }

pub fn lap_reset() {
    LAPS.with(|l| *l.borrow_mut() = (Some(Instant::now()), Vec::new()));
}

pub fn lap(name: &'static str) {
    LAPS.with(|l| {
        let l = &mut *l.borrow_mut();
        let now = Instant::now();
        if let Some(t) = l.0 {
            l.1.push((name, now.duration_since(t).as_secs_f64() * 1e3));
        }
        l.0 = Some(now);
    });
}

/// `name=ms` pairs since the last `lap_reset`, in order.
pub fn laps() -> String {
    LAPS.with(|l| l.borrow().1.iter().map(|(n, ms)| format!("{n}={ms:.1}")).collect::<Vec<_>>().join(" "))
}
