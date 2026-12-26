//! Data stacks. Each is a stretch of address space, 2 GB unless the program says otherwise, of which
//! the system provides memory as it is touched, and a guard after it that ends what grows too far.
//!
//! A table of all of them, for the whole process, is what a fault is looked up in. It is only atomics,
//! as a signal handler may look at any time, and does not care which thread a fault is in: a program's
//! memory may be used by another thread than made it.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicUsize, Ordering::*};
use std::io::Write;
use std::sync::{Mutex, Once, OnceLock};

/// What a program was built for: `goose --stack-reserve` and its like, as `gs_rt_start` has it.
#[derive(Clone, Copy)]
struct Config {
    reserve: usize,
    gap: usize,
    budget: u64,
    main: i64,
    worker: i64,
}
const DEFAULT: Config = Config { reserve: 2 << 30, gap: 1 << 20, budget: 32 << 40, main: 0, worker: 0 };

/// The data stacks of one thread of a program.
pub struct Regions {
    slots: Vec<usize>,
    config: Config,
}

/// One stack's entry in the table. Free if `base` is 0.
struct Slot {
    base: AtomicUsize,
    /// Of which without the guard.
    usable: AtomicUsize,
    size: AtomicUsize,
    reserve: AtomicUsize,
    /// Where the generated code keeps the top.
    top: AtomicPtr<c_void>,
    /// The worker it belongs to, or -1.
    worker: AtomicI64,
    /// On Windows, the end of what the fault handler has provided memory for.
    committed: AtomicUsize,
}
const CHUNK: usize = 256;
type Chunk = [Slot; CHUNK];
static TABLE: [AtomicPtr<Chunk>; 4096] = [const { AtomicPtr::new(core::ptr::null_mut()) }; 4096];
/// How much of the table has ever been in use.
static USED: AtomicUsize = AtomicUsize::new(0);
static FREE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Smaller than what programs ask for once the system has refused as much.
static LIMIT: AtomicUsize = AtomicUsize::new(if cfg!(miri) {
    16 << 20
} else if cfg!(any(unix, windows)) {
    usize::MAX
} else {
    // All of it is memory in use, and there are 4 GB of addresses.
    8 << 20
});

fn slot(i: usize) -> &'static Slot {
    // Published before USED, and never freed.
    unsafe { &(&*TABLE[i / CHUNK].load(Acquire))[i % CHUNK] }
}
fn find(at: usize) -> Option<&'static Slot> {
    (0..USED.load(Acquire)).map(slot).find(|s| {
        let base = s.base.load(Acquire);
        base != 0 && at.wrapping_sub(base) < s.size.load(Relaxed)
    })
}
fn take_slot() -> usize {
    let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
    free.pop().unwrap_or_else(|| {
        let i = USED.load(Relaxed);
        if i == TABLE.len() * CHUNK {
            super::fail("too many data stack regions");
        }
        if i % CHUNK == 0 {
            let new = || Slot {
                base: AtomicUsize::new(0),
                usable: AtomicUsize::new(0),
                size: AtomicUsize::new(0),
                reserve: AtomicUsize::new(0),
                top: AtomicPtr::new(core::ptr::null_mut()),
                worker: AtomicI64::new(-1),
                committed: AtomicUsize::new(0),
            };
            let chunk: Chunk = core::array::from_fn(|_| new());
            TABLE[i / CHUNK].store(Box::into_raw(Box::new(chunk)), Release);
        }
        USED.store(i + 1, Release);
        i
    })
}

impl Regions {
    pub const fn new() -> Self {
        Regions { slots: Vec::new(), config: DEFAULT }
    }

    /// What `gs_rt_start` is told. The first of any program sets up the process.
    pub fn configure(&mut self, reserve: u64, gap: u64, budget: u64, main: i64, worker: i64) {
        start();
        let reserve = reserve as usize / page() * page();
        if reserve == 0 {
            super::fail("the data stack reservation (GS_STACK_RESERVE) is less than a page");
        }
        self.config = Config { reserve, gap: gap as usize, budget, main, worker };
    }
    /// For a worker of the program that `self` is.
    pub fn like(&self) -> Self {
        Regions { slots: Vec::new(), config: self.config }
    }

    /// # Safety
    /// `top` points to where the stack's top is kept until `release`.
    pub unsafe fn reserve(&mut self, top: *mut c_void) -> *mut u8 {
        let Config { reserve, gap, .. } = self.config;
        let mut usable = reserve.min(LIMIT.load(Relaxed));
        // Where there is no room, all are half as big from then on. That is always safe: the checks
        // Goose leaves out count on no more than `reserve`, and the guard comes sooner.
        let base = loop {
            if let Some(p) = unsafe { os::reserve(usable, usable + gap) } {
                break p;
            }
            if usable <= 1 << 20 {
                super::fail("cannot reserve data stack address space");
            }
            usable = (usable / 2 / page() * page()).min(LIMIT.load(Relaxed));
            LIMIT.fetch_min(usable, Relaxed);
        };
        let i = self.slots.len();
        // Bases agree in their low bits, and loops that store to several stacks at equal offsets run
        // at up to half speed. So each starts at another cache line.
        #[allow(unused_mut)]
        let mut pad = i % (4096 / 64) * 64;
        #[cfg(all(target_os = "linux", not(miri)))]
        if usable >= 64 << 20 {
            // Big stacks in 2 MB pages, for fewer faults and TLB misses. A stack starts 128 to 380 KB
            // before such a page, so that a small one never costs a whole one and a big one gets there
            // at once. In them equal addresses are equal in physical memory too, hence the 37.
            let huge = 2 << 20;
            let from = (base + 2 * huge - 1) & !(huge - 1);
            pad += from - (32 + i * 37 % 64) * 4096 - base;
            static SMALL: OnceLock<bool> = OnceLock::new();
            if !SMALL.get_or_init(|| std::env::var_os("GOSLING_SMALL_PAGES").is_some()) {
                let to = (base + usable) & !(huge - 1);
                unsafe { libc::madvise(from as *mut c_void, to - from, libc::MADV_HUGEPAGE) };
            }
        }
        let n = take_slot();
        let s = slot(n);
        s.usable.store(usable, Relaxed);
        s.size.store(usable + gap, Relaxed);
        s.reserve.store(reserve, Relaxed);
        s.top.store(top, Relaxed);
        s.worker.store(crate::__rt::threads::id(), Relaxed);
        s.committed.store(base, Relaxed);
        s.base.store(base, Release);
        self.slots.push(n);
        (base + pad) as *mut u8
    }

    /// Gives everything back. No pointer into the stacks may be used again.
    /// # Safety
    /// As said.
    pub unsafe fn release(&mut self) {
        // All of it goes: nothing drops a thread's own.
        for n in core::mem::take(&mut self.slots) {
            let s = slot(n);
            let base = s.base.swap(0, AcqRel);
            unsafe { os::release(base, s.size.load(Relaxed)) };
            FREE.lock().unwrap_or_else(|e| e.into_inner()).push(n);
        }
    }

    /// Whether `at..end` is in one of the stacks.
    pub fn have(&self, at: usize, end: usize) -> bool {
        self.slots.iter().any(|n| {
            let base = slot(*n).base.load(Relaxed);
            base <= at && end <= base + slot(*n).usable.load(Relaxed)
        })
    }

    /// Goose's `trim_memory`: the memory above every top goes back to the system.
    /// # Safety
    /// The tops are up to date.
    pub unsafe fn trim(&self) -> u8 {
        let mut ok = true;
        for s in self.slots.iter().map(|n| slot(*n)) {
            let base = s.base.load(Relaxed);
            let usable = s.usable.load(Relaxed);
            let top = unsafe { (s.top.load(Relaxed) as *const usize).read_unaligned() };
            if top.wrapping_sub(base) > usable {
                super::fail("data stack top outside its region in trim_memory");
            }
            let start = top.next_multiple_of(page());
            let mut end = (base + usable) / page() * page();
            if cfg!(windows) {
                end = end.min(s.committed.load(Relaxed));
            }
            if start < end {
                let done = unsafe { discard(start, end - start) };
                ok &= done;
                if done {
                    s.committed.store(start, Relaxed);
                }
            }
        }
        ok as u8
    }

    /// How many threads are worth having: no more than there is address space for.
    pub fn hardware_threads(&self) -> i64 {
        (std::thread::available_parallelism().map_or(1, |n| n.get()) as i64).min(self.thread_cap())
    }
    fn thread_cap(&self) -> i64 {
        let c = &self.config;
        if c.worker <= 0 {
            return i64::MAX;
        }
        let total = (c.budget / (c.reserve + c.gap) as u64).min(i64::MAX as u64) as i64;
        ((total - c.main) / c.worker).max(1)
    }
    pub fn stats(&self, stacks: i64) {
        let (c, id) = (&self.config, crate::__rt::threads::id());
        let usable = c.reserve.min(LIMIT.load(Relaxed));
        let who = if id < 0 { "main".into() } else { format!("worker {id}") };
        let cap = match c.worker {
            1.. => format!("a worker {}, thread cap {}", c.worker, self.thread_cap()),
            _ => "no workers".into(),
        };
        eprintln!(
            "goose stack stats: {who}: {stacks} data stacks, {} regions (reserving {} each); budget {} for {}, main program {}, {cap}",
            self.slots.len(), size(usable as u64), size(c.budget), c.budget / (usable + c.gap) as u64, c.main,
        );
    }
}
impl Default for Regions {
    fn default() -> Self {
        Self::new()
    }
}

/// How much there is still room for in the stack that `at` is in, before its guard.
pub(crate) fn room(at: usize) -> usize {
    find(at).map_or(0, |s| (s.base.load(Relaxed) + s.usable.load(Relaxed)).saturating_sub(at))
}
/// Has the system provide memory from `at` on for something that must not fault there.
pub(crate) fn provide(at: *mut u8, n: usize) {
    for i in (0..n).step_by(page()).chain(n.checked_sub(1)) {
        unsafe { at.add(i).write_volatile(0) };
    }
}

pub(crate) fn page() -> usize {
    static PAGE: OnceLock<usize> = OnceLock::new();
    *PAGE.get_or_init(os::page)
}
/// Whole pages back to the system. They read as zeros again.
pub(crate) unsafe fn discard(start: usize, len: usize) -> bool {
    unsafe { os::discard(start, len) }
}

fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        page();
        os::handle_faults();
    });
}

/// Text put together without allocating, as in a signal handler.
struct Buffer([u8; 400], usize);
impl Write for Buffer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = b.len().min(self.0.len() - self.1);
        self.0[self.1..self.1 + n].copy_from_slice(&b[..n]);
        self.1 += n;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
struct Size(u64);
fn size(n: u64) -> Size {
    Size(n)
}
impl std::fmt::Display for Size {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (mut n, mut unit) = (self.0, 0);
        while unit < 4 && n != 0 && n % 1024 == 0 {
            (n, unit) = (n / 1024, unit + 1);
        }
        write!(f, "{n} {}", ["bytes", "KB", "MB", "GB", "TB"][unit])
    }
}
fn overflow(s: &Slot) -> Buffer {
    let mut b = Buffer([0; 400], 0);
    let _ = write!(b, "goose runtime error: data stack overflow: a value on ");
    let _ = match s.worker.load(Relaxed) {
        id if id >= 0 => write!(b, "worker {id}'s"),
        _ => write!(b, "main's"),
    };
    let (usable, reserve) = (s.usable.load(Relaxed), s.reserve.load(Relaxed));
    let _ = write!(b, " data stacks grew past the {} reserved for it", size(usable as u64));
    if usable < reserve {
        let _ = write!(b, " (halved from {} when the platform ran out of address space)", size(reserve as u64));
    }
    let _ = writeln!(b, "; --stack-reserve or -DGS_STACK_RESERVE raises the reservation, up to 256 TB");
    b
}

/// What the generated code calls where it has seen a stack grow too far itself.
#[cold]
pub unsafe fn gs_stack_overflow(at: *const c_void) -> ! {
    if let Some(s) = find(at as usize) {
        let b = overflow(s);
        let _ = std::io::stderr().write_all(&b.0[..b.1]);
        end(1)
    }
    super::fail("data stack overflow")
}

/// Ends the process. Of threads that want to at once, the first does.
pub fn end(code: i32) -> ! {
    static ENDED: AtomicBool = AtomicBool::new(false);
    if ENDED.swap(true, SeqCst) {
        loop {
            std::thread::park();
        }
    }
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}
pub unsafe fn gs_exit(code: i64) -> ! {
    end(code as i32)
}

/// For Miri, which looks for undefined behavior by interpreting the program and has no `mprotect` or
/// signals. What goes past the end of a stack it sees by itself.
#[cfg(miri)]
mod os {
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, page()).unwrap()
    }
    pub fn page() -> usize {
        4096
    }
    pub unsafe fn reserve(_: usize, size: usize) -> Option<usize> {
        Some(unsafe { alloc_zeroed(layout(size)) } as usize)
    }
    pub unsafe fn release(base: usize, size: usize) {
        unsafe { dealloc(base as *mut u8, layout(size)) }
    }
    pub unsafe fn discard(start: usize, len: usize) -> bool {
        unsafe { (start as *mut u8).write_bytes(0, len) };
        true
    }
    pub fn handle_faults() {}
}

#[cfg(all(unix, not(miri)))]
mod os {
    use super::{find, overflow};
    use core::ffi::{c_int, c_void};
    use core::mem::MaybeUninit;
    use std::sync::OnceLock;

    pub fn page() -> usize {
        match unsafe { libc::sysconf(libc::_SC_PAGESIZE) } {
            n if n > 0 => n as usize,
            _ => 4096,
        }
    }
    const HOW: c_int = libc::MAP_PRIVATE | libc::MAP_ANON;
    pub unsafe fn reserve(usable: usize, size: usize) -> Option<usize> {
        unsafe {
            let how = HOW | libc::MAP_NORESERVE;
            let p = libc::mmap(core::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, how, -1, 0);
            if p == libc::MAP_FAILED {
                return None;
            }
            if libc::mprotect(p.byte_add(usable), size - usable, libc::PROT_NONE) != 0 {
                libc::munmap(p, size);
                super::super::fail("cannot protect data stack guard gap");
            }
            // Most stacks hold a few bytes, which a 2 MB page at the start would be a waste for.
            #[cfg(target_os = "linux")]
            libc::madvise(p, usable.min(2 << 20), libc::MADV_NOHUGEPAGE);
            Some(p as usize)
        }
    }
    pub unsafe fn release(base: usize, size: usize) {
        unsafe { libc::munmap(base as *mut c_void, size) };
    }
    #[cfg(target_vendor = "apple")]
    pub unsafe fn discard(start: usize, len: usize) -> bool {
        // macOS does not reliably take back what is only advised.
        let (at, how) = (start as *mut c_void, HOW | libc::MAP_FIXED);
        unsafe { libc::mmap(at, len, libc::PROT_READ | libc::PROT_WRITE, how, -1, 0) != libc::MAP_FAILED }
    }
    #[cfg(not(target_vendor = "apple"))]
    pub unsafe fn discard(start: usize, len: usize) -> bool {
        unsafe { libc::madvise(start as *mut c_void, len, libc::MADV_DONTNEED) == 0 }
    }

    struct Old(libc::sigaction, libc::sigaction);
    unsafe impl Send for Old {}
    unsafe impl Sync for Old {}
    static OLD: OnceLock<Old> = OnceLock::new();

    /// A fault in a guard ends the process with a message. Any other is for who was here before us.
    pub fn handle_faults() {
        unsafe extern "C" fn handler(signal: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
            unsafe {
                if let Some(s) = find((*info).si_addr() as usize) {
                    let b = overflow(s);
                    libc::write(2, b.0.as_ptr() as *const c_void, b.1);
                    libc::_exit(1);
                }
                // It faults again, and then goes there.
                let old = OLD.get().map(|o| if signal == libc::SIGSEGV { &raw const o.0 } else { &raw const o.1 });
                let default = MaybeUninit::<libc::sigaction>::zeroed();
                libc::sigaction(signal, old.unwrap_or(default.as_ptr()), core::ptr::null_mut());
            }
        }
        unsafe {
            let old = |signal| {
                let mut a = MaybeUninit::<libc::sigaction>::zeroed();
                libc::sigaction(signal, core::ptr::null(), a.as_mut_ptr());
                a.assume_init()
            };
            let _ = OLD.set(Old(old(libc::SIGSEGV), old(libc::SIGBUS)));
            let mut a = MaybeUninit::<libc::sigaction>::zeroed().assume_init();
            a.sa_sigaction = handler as *const () as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            for signal in [libc::SIGSEGV, libc::SIGBUS] {
                if libc::sigaction(signal, &a, core::ptr::null_mut()) != 0 {
                    super::super::fail("cannot install data stack fault handler");
                }
            }
        }
    }
}

#[cfg(all(windows, not(miri)))]
mod os {
    use super::{find, overflow};
    use core::ffi::c_void;
    use core::sync::atomic::Ordering::*;
    use std::io::Write;

    #[repr(C)]
    struct SystemInfo {
        oem: u32,
        page: u32,
        rest: [usize; 6],
    }
    #[repr(C)]
    struct Record {
        code: u32,
        flags: u32,
        next: *mut Record,
        address: *mut c_void,
        n: u32,
        info: [usize; 15],
    }
    #[repr(C)]
    struct Pointers {
        record: *mut Record,
        context: *mut c_void,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemInfo(info: *mut SystemInfo);
        fn VirtualAlloc(at: *mut c_void, size: usize, how: u32, protect: u32) -> *mut c_void;
        fn VirtualFree(at: *mut c_void, size: usize, how: u32) -> i32;
        fn AddVectoredExceptionHandler(first: u32, handler: unsafe extern "system" fn(*mut Pointers) -> i32) -> *mut c_void;
    }
    const COMMIT: u32 = 0x1000;
    const RESERVE: u32 = 0x2000;
    const DECOMMIT: u32 = 0x4000;
    const RELEASE: u32 = 0x8000;
    const READWRITE: u32 = 4;

    pub fn page() -> usize {
        let mut i = SystemInfo { oem: 0, page: 0, rest: [0; 6] };
        unsafe { GetSystemInfo(&mut i) };
        (i.page as usize).max(4096)
    }
    pub unsafe fn reserve(_: usize, size: usize) -> Option<usize> {
        let p = unsafe { VirtualAlloc(core::ptr::null_mut(), size, RESERVE, READWRITE) };
        (!p.is_null()).then_some(p as usize)
    }
    pub unsafe fn release(base: usize, _: usize) {
        unsafe { VirtualFree(base as *mut c_void, 0, RELEASE) };
    }
    pub unsafe fn discard(start: usize, len: usize) -> bool {
        unsafe { VirtualFree(start as *mut c_void, len, DECOMMIT) != 0 }
    }
    /// Reserved memory has to be asked for before use. Being used is the asking.
    pub fn handle_faults() {
        unsafe extern "system" fn handler(p: *mut Pointers) -> i32 {
            unsafe {
                let r = &*(*p).record;
                if r.code != 0xc0000005 {
                    return 0;
                }
                let Some(s) = find(r.info[1]) else { return 0 };
                let (base, usable) = (s.base.load(Relaxed), s.usable.load(Relaxed));
                if r.info[1] - base < usable {
                    // A megabyte at a time. A read below what is there already is of a page given back
                    // by a trim, and gets just that.
                    let at = r.info[1] & !(super::page() - 1);
                    let known = s.committed.load(Relaxed);
                    let n = if at < known && r.info[0] == 0 { super::page() } else { 1 << 20 };
                    let n = n.min(base + usable - at);
                    if !VirtualAlloc(at as *mut c_void, n, COMMIT, READWRITE).is_null() {
                        s.committed.fetch_max(at + n, Relaxed);
                        return -1;
                    }
                    let _ = std::io::stderr().write_all(b"goose runtime error: out of memory committing a data stack\n");
                } else {
                    let b = overflow(s);
                    let _ = std::io::stderr().write_all(&b.0[..b.1]);
                }
                std::process::exit(1)
            }
        }
        if unsafe { AddVectoredExceptionHandler(1, handler) }.is_null() {
            super::super::fail("cannot install data stack fault handler");
        }
    }
}

/// WebAssembly, which has no memory that cannot be touched, and so nothing to end what outgrows a stack: Goose leaves
/// out its checks where a guard would do. Only who wrote the program can know that it does not.
#[cfg(not(any(unix, windows, miri)))]
mod os {
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, page()).unwrap()
    }
    pub fn page() -> usize {
        4096
    }
    pub unsafe fn reserve(_: usize, size: usize) -> Option<usize> {
        if !cfg!(feature = "unguarded-stacks") {
            super::super::fail(
                "nothing guards the end of a data stack on this platform: see the feature unguarded-stacks of gosling",
            );
        }
        let p = unsafe { alloc_zeroed(layout(size)) };
        (!p.is_null()).then_some(p as usize)
    }
    pub unsafe fn release(base: usize, size: usize) {
        unsafe { dealloc(base as *mut u8, layout(size)) }
    }
    pub unsafe fn discard(start: usize, len: usize) -> bool {
        unsafe { (start as *mut u8).write_bytes(0, len) };
        true
    }
    pub fn handle_faults() {}
}

/// Goose's compiler counts on 64 MB for the main thread. Elsewhere that is the linker's business.
pub unsafe fn gs_raise_main_stack() {
    #[cfg(all(target_os = "linux", not(miri)))]
    unsafe {
        let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_STACK, &mut r) == 0 {
            let want = r.rlim_max.min(64 << 20);
            if r.rlim_cur < want {
                r.rlim_cur = want;
                libc::setrlimit(libc::RLIMIT_STACK, &r);
            }
        }
    }
}
