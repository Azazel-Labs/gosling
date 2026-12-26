//! Goose's own threads inside Rust: instances, failures and shutdown.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
use std::time::{Duration, Instant};

mod pool {
    gosling::goose! {
        import std;

        struct Job { n: i64 }
        struct Result { n: i64, squares: i64[>..] }     // variable-size messages, in one piece
        var bias = 1;

        extern fn rust_note(x: i64);

        thread_fn worker() {
            loop {
                let job = qget<Job>();
                guard job.n >= 0 else { break; }
                if job.n == 666 { abort("unlucky"); }
                var r = Result { n: job.n, squares: [] };
                for i in job.n { r.squares.push(i * i + bias); }
                bias++;                                 // this worker's own copy
                qput(r);
            }
            rust_note(1);
        }

        export fn sum_squares(jobs: i64, workers: i64) -> i64 {
            var ids: i64[>..] = [];
            for w in workers { ids.push(thread_spawn(worker)); }
            for j in jobs { qput(Job { n: j }); }
            var got = 0;
            for j in jobs { got += qget<Result>().squares.len; }
            for w in workers { qput(Job { n: -1 }); }
            for id in ids { thread_wait(id); }
            got
        }

        export fn one_fails() -> i64 {
            for w in 3 { thread_spawn(worker); }
            qput(Job { n: 666 });
            qget<Result>().n                            // never comes
        }

        export fn leave_waiting(n: i64) { for i in n { thread_spawn(worker); } }

        thread_fn fragile(i: i64) { let xs = [1, 2, 3]; print(xs[i]); }
        export fn contained(i: i64) -> u8[>..] {
            var msg: u8[>..] = [];
            let id = thread_spawn_contained(fragile, i);
            if thread_wait(id, msg) { msg.append("fine"); }
            msg
        }
    }
    use super::*;
    pub static NOTES: AtomicI64 = AtomicI64::new(0);
    #[unsafe(no_mangle)]
    extern "C-unwind" fn rust_note(x: i64) {
        NOTES.fetch_add(x, SeqCst);
    }
}

mod par {
    gosling::goose! {
        export fn halve(xs: f64[:]) { par for &x in xs { x *= 0.5; } }
        export fn total(xs: const f64[:]) -> f64 { reduce var t = 0.0; par simd for x in xs { t += x; } t }
        var scale = 1.0;
        var table: f64[4096] = [0.0; 4096];                      // big enough to live on the heap
        export fn scaled(n: i64, by: f64) -> f64[>..] {
            scale = by;
            for i in 4096 { table[i] = i; }
            var xs: f64[>..] = [];
            xs.resize(n, 1.0);
            par for i in xs.len { xs[i] = xs[i] * scale + table[i % 4096]; }
            xs
        }
        export fn lookup(out: distinct i64[:], at: const i64[:], table: const i64[:]) {
            assert(out.len == at.len);
            par for i in out.len { out[i] = table[at[i]]; }
        }
    }
}

/// How many threads this process has, where the system lists them as files. Elsewhere none are ever counted.
fn os_threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, |d| d.count())
}

// One test, because it counts the process's threads.
#[test]
fn threads() {
    // SAFETY: nothing else runs yet. Goose leaves small machines without a pool by default.
    unsafe { std::env::set_var("GOOSE_THREADS", "4") };

    // Many instances at once, each with its own queues and workers.
    std::thread::scope(|s| {
        for t in 0..8 {
            s.spawn(move || {
                for r in 0..20 {
                    assert_eq!(pool::sum_squares(50 + t, 1 + r % 4), (0..50 + t).sum::<i64>());
                }
            });
        }
    });
    assert_eq!(pool::NOTES.load(SeqCst), 8 * 50);

    // A worker's failure is the caller's panic, also where the caller waits for ever.
    for _ in 0..50 {
        let e = catch_unwind(pool::one_fails).unwrap_err();
        let msg = e.downcast_ref::<String>().unwrap();
        assert!(msg.contains("unlucky") && msg.contains("tests/threads.rs:"), "{msg}");
        assert_eq!(pool::sum_squares(10, 2), 45);
    }

    // Contained workers report instead.
    assert_eq!(pool::contained(1), b"fine");
    let msg = String::from_utf8(pool::contained(5)).unwrap();
    assert!(msg.contains("index 5 out of bounds"), "{msg}");

    // Workers left waiting go when the thread that owns them does.
    let before = os_threads();
    for _ in 0..50 {
        std::thread::spawn(|| pool::leave_waiting(10)).join().unwrap();
    }
    let t = Instant::now();
    while os_threads() > before + 4 {
        assert!(t.elapsed() < Duration::from_secs(20), "{} threads left", os_threads() - before);
        std::thread::sleep(Duration::from_millis(5));
    }

    // par for.
    let mut xs: Vec<f64> = (0..1_000_003).map(|i| i as f64).collect();
    par::halve(&mut xs);
    assert!(xs.iter().enumerate().all(|(i, x)| *x == i as f64 * 0.5));
    assert_eq!(par::total(&xs), 0.5 * (1_000_002.0 * 1_000_003.0 / 2.0));
    // A pool thread sees the calling thread's globals, whichever thread that is.
    std::thread::scope(|s| {
        for t in 1..5 {
            s.spawn(move || {
                for r in 0..50 {
                    let by = (t * 100 + r) as f64;
                    let xs = par::scaled(20_000, by);
                    assert!(xs.iter().enumerate().all(|(i, x)| *x == by + (i % 4096) as f64));
                }
            });
        }
    });
    let table: Vec<i64> = (0..1000).map(|x| x * 3).collect();
    let mut at: Vec<i64> = (0..100_000).map(|x| x * 7 % 1000).collect();
    let mut out = vec![0; at.len()];
    par::lookup(&mut out, &at, &table);
    assert!(out.iter().zip(&at).all(|(o, a)| *o == a * 3));
    for bad in [0, 50_000, 99_999] {
        let was = std::mem::replace(&mut at[bad], 1000);
        let e = catch_unwind(AssertUnwindSafe(|| par::lookup(&mut out, &at, &table))).unwrap_err();
        assert!(e.downcast_ref::<String>().unwrap().contains("index 1000 out of bounds"));
        at[bad] = was;
        par::lookup(&mut out, &at, &table);
    }
    // From several threads at once, of which one gets the pool.
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                let mut xs = vec![2.0; 50_000];
                (0..30).for_each(|_| par::halve(&mut xs));
                assert!(xs.iter().all(|x| *x == 2.0 * 0.5f64.powi(30)));
            });
        }
    });
}
