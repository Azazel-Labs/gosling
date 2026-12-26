//! Where the parts of a `par for` run: Goose's own pool of threads, one for the process, or with the
//! feature `rayon` that crate's, for programs that have it anyway.
//!
//! One loop at a time. A loop started inside of another, or beside one, runs in its own thread.

use core::cell::Cell;
use core::ffi::c_void;
use std::sync::{Mutex, OnceLock};

/// Runs `lo..hi` of a loop, as part `c`.
pub type Body = unsafe fn(lo: i64, hi: i64, c: i64, env: *mut c_void);

/// What the generated code has room for.
const MOST: i64 = 256;

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}
/// Marks this thread as inside a loop.
struct Inside(bool);
impl Inside {
    fn enter() -> Self {
        Inside(INSIDE.with(|i| i.replace(true)))
    }
}
impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.with(|i| i.set(self.0));
    }
}

#[derive(Clone, Copy)]
struct Job {
    body: Body,
    env: *mut c_void,
    lo: i64,
    hi: i64,
    chunks: i64,
}
// `body` is made to run in several threads at once.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
impl Job {
    fn run(&self, c: i64) {
        let n = self.hi.wrapping_sub(self.lo) as u64;
        let (base, rem) = ((n / self.chunks as u64) as i64, (n % self.chunks as u64) as i64);
        let lo = self.lo.wrapping_add(c.wrapping_mul(base)).wrapping_add(c.min(rem));
        unsafe { (self.body)(lo, lo.wrapping_add(base + (c < rem) as i64), c, self.env) }
    }
}

/// How many parts `par_for` would make of `lo..hi`.
pub unsafe fn gs_par_chunks(lo: i64, hi: i64) -> i64 {
    if hi <= lo || INSIDE.with(|i| i.get()) {
        return 1;
    }
    let n = hi.wrapping_sub(lo) as u64;
    if n <= 1 { 1 } else { n.min(threads::count() as u64) as i64 }
}

/// # Safety
/// `body` can take parts of `lo..hi` in any threads at once, and does not unwind.
pub unsafe fn par_for(body: Body, env: *mut c_void, lo: i64, hi: i64) {
    if hi <= lo {
        return;
    }
    let chunks = unsafe { gs_par_chunks(lo, hi) };
    static ONE: Mutex<()> = Mutex::new(());
    let alone = ONE.try_lock().or_else(|e| match e {
        std::sync::TryLockError::Poisoned(p) => Ok(p.into_inner()),
        e => Err(e),
    });
    let _inside = Inside::enter();
    match alone {
        Ok(_one) if chunks > 1 => threads::run(Job { body, env, lo, hi, chunks }),
        _ => unsafe { body(lo, hi, 0, env) },
    }
}

fn wanted() -> i64 {
    static N: OnceLock<i64> = OnceLock::new();
    *N.get_or_init(|| {
        let set = |n: &str| std::env::var(n).ok().and_then(|s| s.trim().parse::<i64>().ok());
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()) as i64;
        // One CPU stays idle, and one more for every sixteen. With all taken, whatever else runs
        // holds up a part, and with it the loop, by a slice of the scheduler's time.
        set("GOOSE_THREADS").unwrap_or(cpus - 1 - cpus / 16).clamp(1, MOST)
    })
}

#[cfg(feature = "rayon")]
mod threads {
    use super::{Inside, Job, MOST};
    pub fn count() -> i64 {
        match std::env::var_os("GOOSE_THREADS") {
            Some(_) => super::wanted(),
            None => (rayon::current_num_threads() as i64).min(MOST),
        }
    }
    pub fn run(job: Job) {
        rayon::in_place_scope(|s| {
            for c in 1..job.chunks {
                s.spawn(move |_| {
                    let _inside = Inside::enter();
                    { job }.run(c)
                });
            }
            job.run(0);
        });
    }
}

#[cfg(not(feature = "rayon"))]
mod threads {
    use super::{Inside, Job, MOST};
    use core::sync::atomic::{AtomicI64, Ordering::*};
    use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

    /// Threads look for work, and the caller for its end, a while before they sleep: many loops are
    /// done sooner than a sleeping thread is woken.
    struct Pool {
        /// Which loop this is, times MOST, and how many of the threads take part.
        generation: AtomicI64,
        /// Threads done with their part.
        done: AtomicI64,
        spin: u32,
        /// Written before `generation`, and only while no thread is at work.
        job: Mutex<Option<Job>>,
        wake: Condvar,
        finished: Condvar,
        /// How many there are.
        threads: AtomicI64,
    }
    static POOL: OnceLock<Pool> = OnceLock::new();

    fn lock(m: &Mutex<Option<Job>>) -> MutexGuard<'_, Option<Job>> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn pool() -> &'static Pool {
        let mut new = false;
        let pool = POOL.get_or_init(|| {
            new = true;
            Pool {
                generation: AtomicI64::new(0),
                done: AtomicI64::new(0),
                spin: std::env::var("GOOSE_SPIN").ok().and_then(|s| s.parse().ok()).unwrap_or(10_000),
                job: Mutex::new(None),
                wake: Condvar::new(),
                finished: Condvar::new(),
                threads: AtomicI64::new(0),
            }
        });
        if new {
            for c in 1..super::wanted() {
                let named = std::thread::Builder::new().name("goose par for".into());
                // With fewer than wanted, loops are cut into fewer parts.
                if named.spawn(move || work(pool, c)).is_err() {
                    break;
                }
                pool.threads.store(c, Relaxed);
            }
        }
        pool
    }
    pub fn count() -> i64 {
        pool().threads.load(Relaxed) + 1
    }

    fn work(p: &'static Pool, c: i64) {
        let _inside = Inside::enter();
        let mut seen = 0;
        loop {
            let mut spun = 0;
            while p.generation.load(Acquire) == seen && spun < p.spin {
                spun += 1;
                core::hint::spin_loop();
            }
            let job;
            {
                let mut j = lock(&p.job);
                while p.generation.load(Acquire) == seen {
                    j = p.wake.wait(j).unwrap_or_else(|e| e.into_inner());
                }
                seen = p.generation.load(Acquire);
                job = *j;
            }
            let active = seen % MOST;
            if let (true, Some(job)) = (c <= active, job) {
                job.run(c);
                if p.done.fetch_add(1, AcqRel) + 1 == active {
                    drop(lock(&p.job));
                    p.finished.notify_one();
                }
            }
        }
    }

    pub fn run(job: Job) {
        let (p, others) = (pool(), job.chunks - 1);
        p.done.store(0, Release);
        {
            let mut j = lock(&p.job);
            *j = Some(job);
            let epoch = p.generation.load(Relaxed) / MOST;
            p.generation.store((epoch + 1) * MOST + others, Release);
        }
        p.wake.notify_all();
        job.run(0);
        let mut spun = 0;
        while p.done.load(Acquire) != others {
            if spun < p.spin {
                spun += 1;
                core::hint::spin_loop();
                continue;
            }
            let mut j = lock(&p.job);
            while p.done.load(Acquire) != others {
                j = p.finished.wait(j).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}
