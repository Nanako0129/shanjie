//! tinylm_sigmask_probe: ITEM-E §3.8(f) 3-phase probe verifying whether Apple Accelerate's
//! `cblas_sgemm` (under per-thread `BLASSetThreading(SINGLE)`) or vForce (`vvtanhf`, `vvexpf`)
//! spawns auxiliary worker threads that receive process-directed POSIX signals (`SIGUSR1`,
//! `SIGPROF`, `SIGPIPE`) while the caller's thread blocks them. Self-contained (`std` + raw
//! Darwin FFI + Accelerate framework); adds no items to `core` and does not enter `cargo test`.
//!
//! macOS only; on every other target `main` is empty (so `cargo check --examples` passes on
//! Linux, Windows, and iOS with zero warnings).
//!
//! Sequential phases (each spawned in a brand-new child process so parked GCD workqueue threads
//! from the control phase never leak into later phases):
//!   1. `control`: m=600 logits (600x512x10378, CblasTrans) + fc1 (600x512x2048, CblasNoTrans)
//!      WITHOUT `BLASSetThreading` (proves auxiliary GCD threads receive SIGPROF/SIGPIPE).
//!   2. `single`: m=600 logits + fc1 + qkv (600x512x1536, CblasNoTrans) with every `cblas_sgemm`
//!      call wrapped in the per-thread `BLASGetThreading` -> `BLASSetThreading(1)` -> restore guard.
//!   3. `vforce`: `vvtanhf` and `vvexpf` across both shipped max lengths and `parse`-allowed max
//!      lengths without `BLASSetThreading`.
//!
//! Exit codes (§3.8(f), §5 #8, §7):
//!   0  PASS: valid run AND `single` and `vforce` handled counts are all 0
//!   2  INVALID_RUN: handshake failed, send count < 200, send fell outside compute window,
//!      zero iterations, child exited non-zero, `control` phase `SIGPROF + SIGPIPE == 0`,
//!      or `single` phase `BLASGetThreading()` inside guard != 1
//!   3  STOP_AUX_THREAD_SIGNAL: valid run AND `single` or `vforce` handled >= 1 signal

#[cfg(target_os = "macos")]
mod probe {
    use std::ffi::{c_char, c_void};
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// <sys/signal.h> (MacOSX.sdk): `pthread_sigmask` `how` value.
    const SIG_BLOCK: i32 = 1;

    /// <sys/signal.h> (MacOSX.sdk): POSIX signal numbers.
    const SIGPIPE: i32 = 13;
    const SIGPROF: i32 = 27;
    const SIGUSR1: i32 = 30;

    /// <sys/signal.h> (MacOSX.sdk): `sigaction` flags and ignore sentinel `(void (*)(int))1`.
    const SA_RESTART: i32 = 0x0002;
    const SIG_IGN: usize = 1;

    /// <sys/fcntl.h> (MacOSX.sdk): file status flags.
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0x0004;

    /// <sys/errno.h> (MacOSX.sdk): error codes.
    const EINTR: i32 = 4;
    const EAGAIN: i32 = 35;

    /// <unistd.h> (MacOSX.sdk): standard input file descriptor.
    const STDIN_FILENO: i32 = 0;

    /// Accelerate `<vecLib/cblas.h>`: CBLAS order and transpose constants.
    const CBLAS_ROW_MAJOR: i32 = 101;
    const CBLAS_NO_TRANS: i32 = 111;
    const CBLAS_TRANS: i32 = 112;

    /// Accelerate `<vecLib/thread_api.h>`: `BLAS_THREADING_MULTI_THREADED = 0`,
    /// `BLAS_THREADING_SINGLE_THREADED = 1`.
    const BLAS_THREADING_SINGLE_THREADED: u32 = 1;

    const PREFIX: &str = "tinylm-sigmask probe:";
    const MIN_PER_SIGNAL: usize = 200;
    const TARGET_PER_SIGNAL: usize = 250;
    const SEND_INTERVAL: Duration = Duration::from_micros(600);

    /// Shipped large-batch GEMM shapes (`m = 600`, `k = 512`).
    const M_LARGE: i32 = 600;
    const K_DIM: i32 = 512;
    const N_LOGITS: i32 = 10_378;
    const N_FC1: i32 = 2_048;
    const N_QKV: i32 = 1_536;

    /// vForce lengths from `core/src/tinylm.rs`: shipped max and `parse`-allowed max.
    /// `tanh` shipped max: `BATCH=8 * ctx=64 * 4*d=2048 = 1_048_576`.
    /// `tanh` `parse` max: `BATCH=8 * MAX_CTX=1024 * 4*MAX_D=8192 = 67_108_864`.
    /// `exp` shipped max: `V = 10_378`; `parse` max: `MAX_V = 65_536` (plus 67_108_864 stress).
    const VFORCE_TANH_SHIPPED_LEN: i32 = 512 * 2_048;
    const VFORCE_TANH_PARSE_LEN: i32 = 8 * 1_024 * 4 * 2_048;
    const VFORCE_EXP_SHIPPED_LEN: i32 = 10_378;
    const VFORCE_EXP_PARSE_LEN: i32 = 65_536;

    static H_USR1: AtomicUsize = AtomicUsize::new(0);
    static H_PROF: AtomicUsize = AtomicUsize::new(0);
    static H_PIPE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Control,
        Single,
        Vforce,
    }

    impl Phase {
        fn as_str(self) -> &'static str {
            match self {
                Phase::Control => "control",
                Phase::Single => "single",
                Phase::Vforce => "vforce",
            }
        }

        fn from_str(s: &str) -> Option<Self> {
            match s {
                "control" => Some(Phase::Control),
                "single" => Some(Phase::Single),
                "vforce" => Some(Phase::Vforce),
                _ => None,
            }
        }
    }

    /// <sys/signal.h> (MacOSX.sdk, 64-bit): `struct sigaction`.
    #[repr(C)]
    struct SigAction {
        sa_handler: usize,
        sa_mask: u32,
        sa_flags: i32,
    }

    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn cblas_sgemm(
            order: i32,
            ta: i32,
            tb: i32,
            m: i32,
            n: i32,
            k: i32,
            alpha: f32,
            a: *const f32,
            lda: i32,
            b: *const f32,
            ldb: i32,
            beta: f32,
            c: *mut f32,
            ldc: i32,
        );
        fn vvtanhf(y: *mut f32, x: *const f32, n: *const i32);
        fn vvexpf(y: *mut f32, x: *const f32, n: *const i32);
        fn BLASGetThreading() -> u32;
        fn BLASSetThreading(threading: u32) -> i32;
    }

    extern "C" {
        fn sigaction(sig: i32, act: *const SigAction, oact: *mut SigAction) -> i32;
        fn pthread_sigmask(how: i32, set: *const u32, oset: *mut u32) -> i32;
        fn sigpending(set: *mut u32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
        fn signal(sig: i32, handler: usize) -> usize;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn read(fd: i32, buf: *mut u8, nbyte: usize) -> isize;
        fn __error() -> *mut i32;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> i32;
    }

    struct BlasSingleGuard {
        prev: u32,
    }

    impl Drop for BlasSingleGuard {
        fn drop(&mut self) {
            // SAFETY: `self.prev` was returned by `BLASGetThreading()` on this thread.
            let rc = unsafe { BLASSetThreading(self.prev) };
            if !std::thread::panicking() {
                debug_assert_eq!(rc, 0, "BLASSetThreading(restore) failed: {rc}");
            }
        }
    }

    fn with_blas_single_threaded<R>(f: impl FnOnce(u32) -> R) -> R {
        // SAFETY: thread-local Accelerate threading API (`<vecLib/thread_api.h>`).
        let prev = unsafe { BLASGetThreading() };
        // SAFETY: `BLAS_THREADING_SINGLE_THREADED` (1) is a valid `<vecLib/thread_api.h>` value.
        let rc = unsafe { BLASSetThreading(BLAS_THREADING_SINGLE_THREADED) };
        assert_eq!(rc, 0, "BLASSetThreading(SINGLE) failed: {rc}");
        let guard = BlasSingleGuard { prev };
        // SAFETY: read back current thread's BLAS threading mode inside the guard.
        let inside = unsafe { BLASGetThreading() };
        let out = f(inside);
        drop(guard);
        out
    }

    extern "C" fn on_usr1(_sig: i32) {
        H_USR1.fetch_add(1, Ordering::Relaxed);
    }

    extern "C" fn on_prof(_sig: i32) {
        H_PROF.fetch_add(1, Ordering::Relaxed);
    }

    extern "C" fn on_pipe(_sig: i32) {
        H_PIPE.fetch_add(1, Ordering::Relaxed);
    }

    const fn sig_bit(sig: i32) -> u32 {
        1u32 << ((sig - 1) as u32)
    }

    fn last_errno() -> i32 {
        // SAFETY: `__error()` returns the calling thread's valid `errno` pointer on Darwin.
        unsafe { *__error() }
    }

    fn install_handler(sig: i32, handler: extern "C" fn(i32)) {
        let sa = SigAction {
            sa_handler: handler as *const () as usize,
            sa_mask: 0,
            sa_flags: SA_RESTART,
        };
        // SAFETY: `sa` is initialized and `oact` is null.
        let rc = unsafe { sigaction(sig, &sa, std::ptr::null_mut()) };
        assert_eq!(rc, 0, "sigaction({sig}) failed with errno={}", last_errno());
    }

    fn set_nonblocking(fd: i32, nonblocking: bool) -> bool {
        // SAFETY: `F_GETFL` takes no variadic pointer arguments on an open fd.
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return false;
        }
        let next = if nonblocking {
            flags | O_NONBLOCK
        } else {
            flags & !O_NONBLOCK
        };
        // SAFETY: `F_SETFL` takes one `c_int` status-flags argument.
        unsafe { fcntl(fd, F_SETFL, next) >= 0 }
    }

    enum StopPoll {
        Continue,
        Stop,
    }

    fn poll_stop_byte() -> StopPoll {
        let mut b = 0u8;
        loop {
            // SAFETY: `STDIN_FILENO` is open and non-blocking; `&mut b` is a valid 1-byte buffer.
            let n = unsafe { read(STDIN_FILENO, &mut b, 1) };
            if n == 1 {
                if b == b'Q' {
                    return StopPoll::Stop;
                }
                continue;
            }
            if n == 0 {
                return StopPoll::Stop;
            }
            let err = last_errno();
            if err == EINTR {
                continue;
            }
            if err == EAGAIN {
                return StopPoll::Continue;
            }
            return StopPoll::Stop;
        }
    }

    fn fill_deterministic(len: usize, seed: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (((i.wrapping_add(seed)) % 97) as f32 - 48.0) * 0.01)
            .collect()
    }

    fn fill_nonpositive(len: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; len];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = -((i % 1000) as f32) * 0.001;
        }
        v
    }

    fn signal_ready_and_start() {
        {
            let mut out = std::io::stdout().lock();
            out.write_all(b"R").expect("write R");
            out.flush().expect("flush R");
        }
        assert!(
            set_nonblocking(STDIN_FILENO, true),
            "set stdin nonblocking failed with errno={}",
            last_errno()
        );
        {
            let mut out = std::io::stdout().lock();
            out.write_all(b"S").expect("write S");
            out.flush().expect("flush S");
        }
    }

    fn run_gemm_loop(with_qkv: bool, wrap_single: bool) -> (usize, Option<u32>) {
        let a_buf = fill_deterministic((M_LARGE as usize) * (K_DIM as usize), 1);
        let b_logits = fill_deterministic((N_LOGITS as usize) * (K_DIM as usize), 13);
        let mut c_logits = vec![0.0f32; (M_LARGE as usize) * (N_LOGITS as usize)];
        let b_fc1 = fill_deterministic((K_DIM as usize) * (N_FC1 as usize), 19);
        let mut c_fc1 = vec![0.0f32; (M_LARGE as usize) * (N_FC1 as usize)];
        let b_qkv = if with_qkv {
            fill_deterministic((K_DIM as usize) * (N_QKV as usize), 7)
        } else {
            Vec::new()
        };
        let mut c_qkv = if with_qkv {
            vec![0.0f32; (M_LARGE as usize) * (N_QKV as usize)]
        } else {
            Vec::new()
        };

        signal_ready_and_start();

        let mut iters: usize = 0;
        let mut observed_inside: Option<u32> = None;
        let mut record_inside = |inside: u32| {
            match observed_inside {
                None => observed_inside = Some(inside),
                Some(prev)
                    if prev == BLAS_THREADING_SINGLE_THREADED
                        && inside != BLAS_THREADING_SINGLE_THREADED =>
                {
                    observed_inside = Some(inside);
                }
                _ => {}
            }
        };

        loop {
            let mut call_logits = || {
                // SAFETY: `a_buf`, `b_logits`, and `c_logits` match `M_LARGE x K_DIM`,
                // `N_LOGITS x K_DIM` (`CBLAS_TRANS`), and `M_LARGE x N_LOGITS`.
                unsafe {
                    cblas_sgemm(
                        CBLAS_ROW_MAJOR,
                        CBLAS_NO_TRANS,
                        CBLAS_TRANS,
                        M_LARGE,
                        N_LOGITS,
                        K_DIM,
                        1.0,
                        a_buf.as_ptr(),
                        K_DIM,
                        b_logits.as_ptr(),
                        K_DIM,
                        0.0,
                        c_logits.as_mut_ptr(),
                        N_LOGITS,
                    );
                }
            };
            let mut call_fc1 = || {
                // SAFETY: `a_buf`, `b_fc1`, and `c_fc1` match `M_LARGE x K_DIM`,
                // `K_DIM x N_FC1` (`CBLAS_NO_TRANS`), and `M_LARGE x N_FC1`.
                unsafe {
                    cblas_sgemm(
                        CBLAS_ROW_MAJOR,
                        CBLAS_NO_TRANS,
                        CBLAS_NO_TRANS,
                        M_LARGE,
                        N_FC1,
                        K_DIM,
                        1.0,
                        a_buf.as_ptr(),
                        K_DIM,
                        b_fc1.as_ptr(),
                        N_FC1,
                        0.0,
                        c_fc1.as_mut_ptr(),
                        N_FC1,
                    );
                }
            };

            if wrap_single {
                with_blas_single_threaded(|inside| {
                    record_inside(inside);
                    call_logits();
                });
                with_blas_single_threaded(|inside| {
                    record_inside(inside);
                    call_fc1();
                });
            } else {
                call_logits();
                call_fc1();
            }

            if with_qkv {
                let mut call_qkv = || {
                    // SAFETY: `a_buf`, `b_qkv`, and `c_qkv` match `M_LARGE x K_DIM`,
                    // `K_DIM x N_QKV` (`CBLAS_NO_TRANS`), and `M_LARGE x N_QKV`.
                    unsafe {
                        cblas_sgemm(
                            CBLAS_ROW_MAJOR,
                            CBLAS_NO_TRANS,
                            CBLAS_NO_TRANS,
                            M_LARGE,
                            N_QKV,
                            K_DIM,
                            1.0,
                            a_buf.as_ptr(),
                            K_DIM,
                            b_qkv.as_ptr(),
                            N_QKV,
                            0.0,
                            c_qkv.as_mut_ptr(),
                            N_QKV,
                        );
                    }
                };
                if wrap_single {
                    with_blas_single_threaded(|inside| {
                        record_inside(inside);
                        call_qkv();
                    });
                } else {
                    call_qkv();
                }
            }

            iters += 1;
            if matches!(poll_stop_byte(), StopPoll::Stop) {
                break;
            }
        }

        let qkv_sink = if with_qkv { c_qkv[0] } else { 0.0 };
        std::hint::black_box(c_logits[0] + c_fc1[0] + qkv_sink);
        (iters, observed_inside)
    }

    fn run_vforce_loop() -> (usize, Option<u32>) {
        let max_len = VFORCE_TANH_PARSE_LEN as usize;
        let x = fill_nonpositive(max_len);
        let mut y = vec![0.0f32; max_len];

        signal_ready_and_start();

        let mut iters: usize = 0;
        loop {
            // SAFETY: all lengths are `<= max_len == x.len() == y.len()`, and `x` and `y` do not alias.
            unsafe {
                vvtanhf(y.as_mut_ptr(), x.as_ptr(), &VFORCE_TANH_SHIPPED_LEN);
                vvtanhf(y.as_mut_ptr(), x.as_ptr(), &VFORCE_TANH_PARSE_LEN);
                vvexpf(y.as_mut_ptr(), x.as_ptr(), &VFORCE_EXP_SHIPPED_LEN);
                vvexpf(y.as_mut_ptr(), x.as_ptr(), &VFORCE_EXP_PARSE_LEN);
                vvexpf(y.as_mut_ptr(), x.as_ptr(), &VFORCE_TANH_PARSE_LEN);
            }
            iters += 1;
            if matches!(poll_stop_byte(), StopPoll::Stop) {
                break;
            }
        }

        std::hint::black_box(y[0] + y[max_len - 1]);
        (iters, None)
    }

    fn child_main(phase: Phase) -> i32 {
        // Install returning handlers and block all 3 signals on the main thread before any work.
        // Keep them blocked through exit so pending process-directed signals never fire during teardown.
        install_handler(SIGUSR1, on_usr1);
        install_handler(SIGPROF, on_prof);
        install_handler(SIGPIPE, on_pipe);
        let mask = sig_bit(SIGUSR1) | sig_bit(SIGPROF) | sig_bit(SIGPIPE);
        // SAFETY: `mask` is a valid `sigset_t`; `oset` is null.
        let rc = unsafe { pthread_sigmask(SIG_BLOCK, &mask, std::ptr::null_mut()) };
        assert_eq!(rc, 0, "pthread_sigmask(SIG_BLOCK) failed: rc={rc}");

        let (iters, blas_threading_inside) = match phase {
            Phase::Control => run_gemm_loop(false, false),
            Phase::Single => run_gemm_loop(true, true),
            Phase::Vforce => run_vforce_loop(),
        };

        let mut pending: u32 = 0;
        // SAFETY: `pending` is a valid writable `sigset_t` (`u32`).
        let prc = unsafe { sigpending(&mut pending) };
        assert_eq!(prc, 0, "sigpending failed with errno={}", last_errno());

        let u = H_USR1.load(Ordering::SeqCst);
        let p = H_PROF.load(Ordering::SeqCst);
        let pi = H_PIPE.load(Ordering::SeqCst);

        {
            let mut out = std::io::stdout().lock();
            match blas_threading_inside {
                Some(inside) => writeln!(
                    out,
                    "Eiters={iters} usr1={u} prof={p} pipe={pi} pending_mask=0x{pending:08x} blas_threading_inside={inside}"
                )
                .expect("write summary"),
                None => writeln!(
                    out,
                    "Eiters={iters} usr1={u} prof={p} pipe={pi} pending_mask=0x{pending:08x}"
                )
                .expect("write summary"),
            }
            out.flush().expect("flush summary");
        }
        0
    }

    fn read_byte_blocking(r: &mut impl Read) -> Option<u8> {
        let mut b = [0u8; 1];
        loop {
            match r.read(&mut b) {
                Ok(1) => return Some(b[0]),
                Ok(0) => return None,
                Ok(_) => unreachable!(),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }

    fn pipe_has_data_or_eof(fd: i32) -> bool {
        let mut b = 0u8;
        loop {
            // SAFETY: `fd` is an open pipe fd and `&mut b` is a valid 1-byte buffer.
            let n = unsafe { read(fd, &mut b, 1) };
            if n < 0 {
                let err = last_errno();
                if err == EINTR {
                    continue;
                }
                return err != EAGAIN;
            }
            return true;
        }
    }

    fn sysctl_str(name: &[u8]) -> String {
        debug_assert!(name.ends_with(b"\0"));
        let mut len = 0usize;
        // SAFETY: `name` is NUL-terminated; querying byte length with null `oldp`.
        let rc = unsafe {
            sysctlbyname(
                name.as_ptr().cast::<c_char>(),
                std::ptr::null_mut(),
                &mut len,
                std::ptr::null(),
                0,
            )
        };
        if rc != 0 || len == 0 {
            return "unknown".to_string();
        }
        let mut buf = vec![0u8; len];
        // SAFETY: `buf` has `len` writable bytes matching `*oldlenp`.
        let rc = unsafe {
            sysctlbyname(
                name.as_ptr().cast::<c_char>(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut len,
                std::ptr::null(),
                0,
            )
        };
        if rc != 0 {
            return "unknown".to_string();
        }
        buf.truncate(len);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    struct ChildSummary {
        iters: usize,
        handled_usr1: usize,
        handled_prof: usize,
        handled_pipe: usize,
        pending_mask: u32,
        blas_threading_inside: Option<u32>,
    }

    fn parse_summary(raw: &str) -> Option<ChildSummary> {
        let line = raw.lines().find(|l| l.starts_with('E'))?;
        let rest = line.strip_prefix('E')?;
        let mut iters = None;
        let mut usr1 = None;
        let mut prof = None;
        let mut pipe = None;
        let mut pending = None;
        let mut blas_threading_inside = None;
        for tok in rest.split_whitespace() {
            let (k, v) = tok.split_once('=')?;
            match k {
                "iters" => iters = v.parse().ok(),
                "usr1" => usr1 = v.parse().ok(),
                "prof" => prof = v.parse().ok(),
                "pipe" => pipe = v.parse().ok(),
                "pending_mask" => {
                    let hex = v.strip_prefix("0x")?;
                    pending = u32::from_str_radix(hex, 16).ok();
                }
                "blas_threading_inside" => blas_threading_inside = v.parse().ok(),
                _ => {}
            }
        }
        Some(ChildSummary {
            iters: iters?,
            handled_usr1: usr1?,
            handled_prof: prof?,
            handled_pipe: pipe?,
            pending_mask: pending?,
            blas_threading_inside,
        })
    }

    struct PhaseResult {
        phase: Phase,
        child_pid: i32,
        iters: usize,
        sent: [usize; 3],
        all_in_window: bool,
        write_ok: bool,
        parse_ok: bool,
        child_ok: bool,
        handled_usr1: usize,
        handled_prof: usize,
        handled_pipe: usize,
        pending_mask: u32,
        blas_threading_inside: Option<u32>,
    }

    impl PhaseResult {
        fn is_valid(&self) -> bool {
            let common = self.all_in_window
                && self.write_ok
                && self.parse_ok
                && self.child_ok
                && self.iters > 0
                && self.sent[0] >= MIN_PER_SIGNAL
                && self.sent[1] >= MIN_PER_SIGNAL
                && self.sent[2] >= MIN_PER_SIGNAL;
            if self.phase == Phase::Single {
                common && self.blas_threading_inside == Some(BLAS_THREADING_SINGLE_THREADED)
            } else {
                common
            }
        }

        fn any_handled(&self) -> bool {
            self.handled_usr1 > 0 || self.handled_prof > 0 || self.handled_pipe > 0
        }
    }

    fn run_phase(exe: &std::path::Path, phase: Phase) -> PhaseResult {
        let mut child = Command::new(exe)
            .arg("--phase")
            .arg(phase.as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn child");

        let pid_u32 = child.id();
        assert!(
            pid_u32 > 0 && pid_u32 <= i32::MAX as u32,
            "invalid child pid {pid_u32}"
        );
        let child_pid = pid_u32 as i32;

        let mut child_stdin = child.stdin.take().expect("child stdin");
        let mut child_stdout = child.stdout.take().expect("child stdout");

        // Wait for Ready ('R') then compute Start ('S').
        let got_r = read_byte_blocking(&mut child_stdout) == Some(b'R');
        let got_s = got_r && read_byte_blocking(&mut child_stdout) == Some(b'S');

        let mut sent = [0usize; 3];
        let mut out_of_window = !(got_r && got_s);

        if !out_of_window {
            let stdout_fd = child_stdout.as_raw_fd();
            if !set_nonblocking(stdout_fd, true) {
                out_of_window = true;
            } else {
                let signals = [SIGUSR1, SIGPROF, SIGPIPE];
                'send: for _ in 0..TARGET_PER_SIGNAL {
                    for (idx, &sig) in signals.iter().enumerate() {
                        if pipe_has_data_or_eof(stdout_fd) {
                            out_of_window = true;
                            break 'send;
                        }
                        assert!(child_pid > 0);
                        // SAFETY: `child_pid` is the live positive PID of our spawned child process.
                        let rc = unsafe { kill(child_pid, sig) };
                        if rc != 0 {
                            out_of_window = true;
                            break 'send;
                        }
                        sent[idx] += 1;
                        std::thread::sleep(SEND_INTERVAL);
                    }
                }
                if pipe_has_data_or_eof(stdout_fd) {
                    out_of_window = true;
                }
                let _ = set_nonblocking(stdout_fd, false);
            }
        } else {
            let _ = child.kill();
        }

        let write_ok = child_stdin.write_all(b"Q").is_ok() && child_stdin.flush().is_ok();
        drop(child_stdin);

        let mut tail = String::new();
        let _ = child_stdout.read_to_string(&mut tail);
        let child_ok = child.wait().map(|s| s.success()).unwrap_or(false);

        let summary = parse_summary(&tail);
        let (iters, handled_usr1, handled_prof, handled_pipe, pending_mask, blas_threading_inside, parse_ok) =
            match summary {
                Some(s) => (
                    s.iters,
                    s.handled_usr1,
                    s.handled_prof,
                    s.handled_pipe,
                    s.pending_mask,
                    s.blas_threading_inside,
                    true,
                ),
                None => (0, 0, 0, 0, 0, None, false),
            };

        PhaseResult {
            phase,
            child_pid,
            iters,
            sent,
            all_in_window: !out_of_window,
            write_ok,
            parse_ok,
            child_ok,
            handled_usr1,
            handled_prof,
            handled_pipe,
            pending_mask,
            blas_threading_inside,
        }
    }

    fn parent_main() -> i32 {
        // Ignore SIGPIPE on parent so a crashed child causes a clean Write Err instead of killing parent.
        // SAFETY: `SIG_IGN` (1) is a valid Darwin `sig_t` sentinel for `signal`.
        unsafe { signal(SIGPIPE, SIG_IGN) };

        let exe = std::env::current_exe().expect("current_exe");
        let control = run_phase(&exe, Phase::Control);
        let single = run_phase(&exe, Phase::Single);
        let vforce = run_phase(&exe, Phase::Vforce);

        let control_aux = control.handled_prof + control.handled_pipe;
        let valid = control.is_valid() && single.is_valid() && vforce.is_valid() && control_aux > 0;
        let exit_code = if !valid {
            2
        } else if single.any_handled() || vforce.any_handled() {
            3
        } else {
            0
        };

        let verdict = match exit_code {
            0 => "PASS",
            3 => "STOP_AUX_THREAD_SIGNAL",
            _ => "INVALID_RUN",
        };

        let model = sysctl_str(b"hw.model\0");
        let arch = sysctl_str(b"hw.machine\0");
        let macos = sysctl_str(b"kern.osproductversion\0");
        let kernel = sysctl_str(b"kern.osrelease\0");

        println!("{PREFIX} machine={model} arch={arch} macos={macos} kernel={kernel}");
        for p in [&control, &single, &vforce] {
            if p.phase == Phase::Single {
                let inside_str = match p.blas_threading_inside {
                    Some(v) => v.to_string(),
                    None => "none".to_string(),
                };
                println!(
                    "{PREFIX} phase=single blas_single=true blas_threading_inside={inside_str}"
                );
            }
            let name = p.phase.as_str();
            println!("{PREFIX} phase={name} pid={} iters={}", p.child_pid, p.iters);
            println!(
                "{PREFIX} phase={name} sent_sigusr1={} sent_sigprof={} sent_sigpipe={} min_required={MIN_PER_SIGNAL} all_in_window={}",
                p.sent[0], p.sent[1], p.sent[2], p.all_in_window
            );
            println!(
                "{PREFIX} phase={name} handled_sigusr1={} handled_sigprof={} handled_sigpipe={}",
                p.handled_usr1, p.handled_prof, p.handled_pipe
            );
            println!(
                "{PREFIX} phase={name} child_pending_mask=0x{:08x} child_ok={}",
                p.pending_mask, p.child_ok
            );
        }
        println!(
            "{PREFIX} verdict={verdict} control_aux_signals={control_aux} exit_code={exit_code}"
        );

        exit_code
    }

    pub fn main() -> i32 {
        let mut args = std::env::args().skip(1);
        if let Some(flag) = args.next() {
            if flag == "--phase" {
                let Some(name) = args.next() else {
                    eprintln!("{PREFIX} missing --phase value");
                    return 2;
                };
                let Some(phase) = Phase::from_str(&name) else {
                    eprintln!("{PREFIX} unknown phase: {name}");
                    return 2;
                };
                if args.next().is_some() {
                    eprintln!("{PREFIX} unexpected extra arguments");
                    return 2;
                }
                return child_main(phase);
            }
            eprintln!("{PREFIX} unknown argument: {flag}");
            return 2;
        }
        parent_main()
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    std::process::exit(probe::main());
}
