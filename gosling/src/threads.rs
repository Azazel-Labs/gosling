//! Goose's threads for the generated code. Not a public interface.
//!
//! To Goose the process is one program: its queues and workers are the process's, and a failure in
//! any thread ends everything. Here a program is an instance of a `goose!` block, of which every
//! Rust thread has one. So its queues and workers hang off a `Program`, which ends with the
//! instance: workers waiting on a queue then are told to stop. A failed worker wakes the thread
//! that called into Goose, whose call panics with the worker's message.

use core::ffi::{c_char, c_int, c_void};
use std::any::Any;
use std::cell::{Cell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::runtime::{self, Regions, gs_abort};

unsafe extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

thread_local! {
    /// A failure in this thread is reported by another, so the panic hook stays out of it.
    static QUIET: Cell<bool> = const { Cell::new(false) };
    /// The worker this thread is, or -1.
    static ID: Cell<i64> = const { Cell::new(-1) };
}
pub(crate) fn quiet() -> bool {
    QUIET.with(|q| q.get())
}

/// What a worker unwinds with when its program is over.
struct Stopped;

type Failure = Box<dyn Any + Send>;

/// Mutexes here guard plain data that is consistent at every unlock.
fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Program {
    /// One per Goose type sent. The generated code has pointers to these slots.
    slots: Box<[UnsafeCell<*const Queue>]>,
    /// The program ended or a worker failed. Set under every lock a wait uses, or a wait that just
    /// looked would miss it.
    over: AtomicBool,
    failure: Mutex<Option<Failure>>,
    workers: Mutex<Workers>,
    ended: Condvar,
    /// None of its own, but how the program's are.
    regions: Mutex<Regions>,
}
// The slots are written by the main program before it starts any worker.
unsafe impl Send for Program {}
unsafe impl Sync for Program {}

#[derive(Default)]
struct Workers {
    next: i64,
    running: HashSet<i64>,
    /// Contained workers that aborted, with the message until someone takes it.
    aborted: HashMap<i64, Option<Vec<u8>>>,
}

struct Queue {
    messages: Mutex<Messages>,
    arrived: Condvar,
}
struct Messages {
    /// malloc'd nodes, as the generated code reads and frees them.
    list: std::collections::VecDeque<Node>,
    limit: i64,
}
struct Node(*mut Header);
unsafe impl Send for Node {}
#[repr(C)]
struct Header {
    next: *mut Header,
    size: i64,
}
impl Drop for Messages {
    fn drop(&mut self) {
        self.list.iter().for_each(|n| unsafe { free(n.0 as *mut c_void) });
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        for s in &mut self.slots {
            if !s.get_mut().is_null() {
                drop(unsafe { Box::from_raw(*s.get_mut() as *mut Queue) });
            }
        }
    }
}

impl Program {
    fn end(&self) {
        let workers = lock(&self.workers);
        self.over.store(true, SeqCst);
        drop(workers);
        self.ended.notify_all();
        for s in &self.slots {
            if let Some(q) = unsafe { (*s.get()).as_ref() } {
                drop(lock(&q.messages));
                q.arrived.notify_all();
            }
        }
    }

    /// Leaves by unwinding if the program is over. Hold no lock.
    fn check(&self) {
        if !self.over.load(Acquire) {
            return;
        }
        if worker() {
            resume_unwind(Box::new(Stopped));
        }
        match lock(&self.failure).take() {
            // Goose's own failures have not been shown yet; a Rust panic in a callback has.
            Some(f) => match f.downcast::<String>() {
                Ok(s) if s.starts_with("goose: ") => panic_any(*s),
                Ok(s) => resume_unwind(s),
                Err(f) => resume_unwind(f),
            },
            None => panic_any("goose: a worker of this program failed".to_string()),
        }
    }
}

/// # Safety
/// For the generated code: `end` or `leave` gives the reference back.
pub unsafe fn new(queues: usize) -> *const Program {
    Arc::into_raw(Arc::new(Program {
        slots: (0..queues).map(|_| UnsafeCell::new(core::ptr::null())).collect(),
        over: AtomicBool::new(false),
        failure: Mutex::new(None),
        workers: Mutex::default(),
        ended: Condvar::new(),
        regions: Mutex::new(Regions::new()),
    }))
}
/// # Safety
/// `p` is from `new`, or null.
pub unsafe fn end(p: *const Program) {
    if !p.is_null() {
        let p = unsafe { Arc::from_raw(p) };
        if !worker() {
            p.end();
        }
    }
}
/// # Safety
/// `p` is a live program.
pub unsafe fn configure(p: *const Program, regions: &Regions) {
    *lock(unsafe { &(*p).regions }) = regions.like();
}
/// For a worker's data stacks.
/// # Safety
/// `p` is a live program.
pub unsafe fn regions(p: *const Program) -> Regions {
    lock(unsafe { &(*p).regions }).like()
}
/// # Safety
/// `m` is from `wait`.
pub unsafe fn free_msg(m: *mut c_void) {
    unsafe { free(m) }
}
/// Which worker's thread this is, or -1.
pub(crate) fn id() -> i64 {
    ID.with(|i| i.get())
}
pub fn worker() -> bool {
    id() >= 0
}
/// # Safety
/// `p` is a live program.
#[inline]
pub unsafe fn check(p: *const Program) {
    unsafe { (*p).check() }
}
/// # Safety
/// `p` is a live program with more than `i` queues.
#[inline]
pub unsafe fn slot(p: *const Program, i: usize) -> *mut c_void {
    unsafe { (&(*p).slots)[i].get() as *mut c_void }
}

type Entry = unsafe fn(*mut u8);

/// # Safety
/// `run` sets this thread up as a worker of the program it is given, and runs `entry` on the bytes.
pub unsafe fn start(
    p: *const Program,
    entry: Entry,
    args: *const c_void,
    size: i64,
    contained: bool,
    run: unsafe fn(*const Program, Entry, *mut u8),
) -> i64 {
    let program = unsafe {
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    };
    program.check();
    let mut bytes = vec![0u8; size.max(1) as usize];
    if size > 0 {
        unsafe { core::ptr::copy_nonoverlapping(args as *const u8, bytes.as_mut_ptr(), size as usize) };
    }
    let id = {
        let mut w = lock(&program.workers);
        w.next += 1;
        let id = w.next - 1;
        w.running.insert(id);
        id
    };
    let theirs = program.clone();
    let body = move || {
        QUIET.with(|q| q.set(true));
        ID.with(|i| i.set(id));
        let result = catch_unwind(AssertUnwindSafe(|| unsafe {
            run(Arc::into_raw(theirs.clone()), entry, bytes.as_mut_ptr())
        }));
        let mut failed = false;
        let mut w = lock(&theirs.workers);
        if let Err(e) = result {
            if e.is::<Stopped>() {
            } else if contained {
                let text = e
                    .downcast_ref::<String>()
                    .map(|s| s.strip_prefix("goose: ").unwrap_or(s).to_string())
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                w.aborted.insert(id, text.map(String::into_bytes));
            } else {
                lock(&theirs.failure).get_or_insert(e);
                failed = true;
            }
        }
        w.running.remove(&id);
        drop(w);
        if failed { theirs.end() } else { theirs.ended.notify_all() }
    };
    // As much as Goose gives a worker.
    if let Err(e) = std::thread::Builder::new().stack_size(8 << 20).spawn(body) {
        lock(&program.workers).running.remove(&id);
        panic_any(format!("goose: cannot create thread: {e}"));
    }
    id
}

/// # Safety
/// As Goose's gs_thread_wait: `msg` is null or, with `len`, to be filled in.
pub unsafe fn wait(
    p: *const Program,
    id: i64,
    msg: *mut *mut u8,
    len: *mut i64,
    file: *const c_char,
    line: c_int,
) -> u8 {
    let p = unsafe { &*p };
    let known = (0..lock(&p.workers).next).contains(&id);
    let yourself = id == ID.with(|i| i.get());
    if !known || yourself {
        unsafe { gs_abort(if known { runtime::THREAD_SELF } else { runtime::THREAD_ID }, file, line) };
    }
    let mut w = lock(&p.workers);
    while w.running.contains(&id) && !p.over.load(Acquire) {
        w = p.ended.wait(w).unwrap_or_else(|e| e.into_inner());
    }
    let aborted = w.aborted.get_mut(&id);
    let returned = aborted.is_none();
    let text = if msg.is_null() { None } else { aborted.and_then(Option::take) };
    drop(w);
    p.check();
    if !msg.is_null() {
        unsafe {
            (*msg, *len) = match text {
                Some(t) => {
                    let m = malloc(t.len().max(1)) as *mut u8;
                    core::ptr::copy_nonoverlapping(t.as_ptr(), m, t.len());
                    (m, t.len() as i64)
                }
                None => (core::ptr::null_mut(), 0),
            };
        }
    }
    returned as u8
}

/// # Safety
/// `slot` is from `slot`, not yet in use.
pub unsafe fn qinit(slot: *mut c_void) {
    let q = Queue {
        messages: Mutex::new(Messages { list: Default::default(), limit: i64::MAX }),
        arrived: Condvar::new(),
    };
    unsafe { *(slot as *mut *const Queue) = Box::into_raw(Box::new(q)) };
}
unsafe fn queue<'a>(slot: *mut c_void) -> &'a Queue {
    unsafe { &**(slot as *mut *const Queue) }
}

/// # Safety
/// `data` has `size` bytes.
pub unsafe fn qput(p: *const Program, slot: *mut c_void, data: *const c_void, size: i64) -> u8 {
    unsafe {
        check(p);
        let q = queue(slot);
        // Before the lock, which then is held only to link it.
        let n = malloc(size_of::<Header>() + size as usize) as *mut Header;
        n.write(Header { next: core::ptr::null_mut(), size });
        core::ptr::copy_nonoverlapping(data as *const u8, n.add(1) as *mut u8, size as usize);
        let mut m = lock(&q.messages);
        if m.list.len() as i64 >= m.limit {
            drop(m);
            free(n as *mut c_void);
            return 0;
        }
        m.list.push_back(Node(n));
        drop(m);
        q.arrived.notify_one();
        1
    }
}

/// The next message, waiting at most `ms` milliseconds, or for ever.
/// # Safety
/// `slot` is a queue of `p`'s.
pub unsafe fn qtake(p: *const Program, slot: *mut c_void, ms: Option<i64>) -> *mut c_void {
    let (p, q) = unsafe { (&*p, queue(slot)) };
    p.check();
    let until = ms.filter(|ms| *ms > 0).map(|ms| Instant::now() + Duration::from_millis(ms.min(i64::MAX / 2_000_000) as u64));
    let mut m = lock(&q.messages);
    loop {
        if let Some(n) = m.list.pop_front() {
            return n.0 as *mut c_void;
        }
        if p.over.load(Acquire) {
            drop(m);
            p.check();
            unreachable!();
        }
        m = match (ms, until) {
            (None, _) => q.arrived.wait(m).unwrap_or_else(|e| e.into_inner()),
            (_, Some(t)) if Instant::now() < t => {
                q.arrived.wait_timeout(m, t - Instant::now()).unwrap_or_else(|e| e.into_inner()).0
            }
            _ => return core::ptr::null_mut(),
        }
    }
}

/// # Safety
/// `slot` is a queue.
pub unsafe fn qlimit(slot: *mut c_void, n: i64, file: *const c_char, line: c_int) {
    unsafe {
        if n <= 0 {
            gs_abort(runtime::QUEUE_LIMIT, file, line);
        }
        lock(&queue(slot).messages).limit = n;
    }
}

/// A `par for`, on Goose's own thread pool. A panic in any part is the caller's.
/// # Safety
/// `body` may be run on parts of lo..hi in any threads at once.
pub unsafe fn par_for(body: runtime::Body, env: *mut c_void, lo: i64, hi: i64) {
    struct Job(runtime::Body, *mut c_void, Mutex<Option<Failure>>);
    unsafe fn part(lo: i64, hi: i64, chunk: i64, job: *mut c_void) {
        let job = unsafe { &*(job as *const Job) };
        let was = QUIET.with(|q| q.replace(true));
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| unsafe { (job.0)(lo, hi, chunk, job.1) })) {
            lock(&job.2).get_or_insert(e);
        }
        QUIET.with(|q| q.set(was));
    }
    let job = Job(body, env, Mutex::new(None));
    unsafe { runtime::par_for(part, &raw const job as *mut c_void, lo, hi) };
    if let Some(e) = job.2.into_inner().unwrap_or_else(|e| e.into_inner()) {
        match e.downcast::<String>() {
            Ok(s) if s.starts_with("goose: ") && !quiet() => panic_any(*s),
            Ok(s) => resume_unwind(s),
            Err(e) => resume_unwind(e),
        }
    }
}
