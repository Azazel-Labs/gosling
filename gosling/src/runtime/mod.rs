//! What Goose programs need besides their own code: memory for their data stacks, the text of
//! numbers, searches, files, and an end for what fails. Goose has it in C; this is the same in Rust,
//! under the same names, for the generated code alone.
//!
//! Pointers into Goose's memory may have any alignment, since Goose packs its data.

#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

mod failures;
mod numbers;
mod pool;
mod regions;
mod search;
mod system;
#[allow(warnings, clippy::all)]
mod trees;

pub use failures::*;
pub use numbers::*;
pub use pool::*;
pub use regions::*;
pub use search::*;
pub use system::*;

use core::ffi::{c_char, c_int, c_void};

/// Goose's growable array: its elements, the last at the top of a data stack.
#[derive(Clone, Copy)]
pub struct Builder {
    /// Points to `Header`, as packed as everything.
    header: *mut Header,
    /// Points to the data stack's top.
    top: *mut *mut u8,
}
#[repr(C, packed)]
struct Header {
    base: *mut u8,
    len: i64,
}

impl Builder {
    /// # Safety
    /// The two pointers of a `gs_rref` of bytes.
    #[inline(always)]
    pub unsafe fn new(header: *mut c_void, stack: *mut c_void) -> Self {
        Builder { header: header.cast(), top: stack.cast() }
    }
    fn top(self) -> *mut u8 {
        unsafe { self.top.read_unaligned() }
    }
    /// Counts `n` bytes that were written at the top, or takes as many away.
    fn grow(self, n: isize) {
        unsafe {
            (*self.header).len += n as i64;
            self.top.write_unaligned(self.top().wrapping_offset(n));
        }
    }
    /// Past what the stack holds this runs into its guard, which ends the process with a message.
    pub fn push(self, bytes: &[u8]) {
        unsafe { core::ptr::copy(bytes.as_ptr(), self.top(), bytes.len()) };
        self.grow(bytes.len() as isize);
    }
}

/// # Safety
/// `p` has `n` bytes that nothing writes to meanwhile, or `n` is not positive.
#[inline(always)]
unsafe fn bytes<'a>(p: *const u8, n: i64) -> &'a [u8] {
    if n <= 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n as usize) } }
}

pub unsafe fn gs_spans_alloc(base: *mut u8, n: *mut i64, top: *mut *mut u8, len: i64, cnt: i64) -> i64 {
    unsafe { aligned(n, top, |n, top| trees::gs_spans_alloc(base, n, top, len, cnt)) }
}
pub unsafe fn gs_spans_free(base: *mut u8, n: *mut i64, top: *mut *mut u8, idx: i64, cnt: i64) {
    unsafe { aligned(n, top, |n, top| trees::gs_spans_free(base, n, top, idx, cnt)) }
}
pub unsafe fn gs_spans_regrow(base: *mut u8, n: *mut i64, top: *mut *mut u8, len: i64, idx: i64, ol: i64, cnt: i64) -> i64 {
    unsafe { aligned(n, top, |n, top| trees::gs_spans_regrow(base, n, top, len, idx, ol, cnt)) }
}
/// Runs `f` on a count and a stack top at addresses of their own.
#[inline(always)]
unsafe fn aligned<R>(n: *mut i64, top: *mut *mut u8, f: impl FnOnce(&mut i64, &mut *mut u8) -> R) -> R {
    unsafe {
        let (mut a, mut b) = (n.read_unaligned(), top.read_unaligned());
        let r = f(&mut a, &mut b);
        n.write_unaligned(a);
        top.write_unaligned(b);
        r
    }
}

macro_rules! slice_pool { ($($name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)*) => { $(
    pub unsafe fn $name(nodes: Builder, tree: *mut c_void, $($a: $t,)* at: *const c_void) $(-> $r)? {
        unsafe {
            let (at, h) = (at as *const trees::gs_loc, nodes.header.read_unaligned());
            // In Goose's memory it may not be aligned.
            let at = at.read_unaligned();
            let mut hdr = trees::gs_rhdr { base: h.base, len: h.len };
            let mut stk = trees::gs_stack { top: nodes.top() };
            let r = trees::$name(trees::gs_rref { hdr: &mut hdr, stk: &mut stk }, tree, $($a,)* &at);
            nodes.header.write_unaligned(Header { base: hdr.base, len: hdr.len });
            nodes.top.write_unaligned(stk.top);
            r
        }
    }
)* } }
slice_pool! {
    gs_slice_pool_place(len: i64, cnt: i64) -> i64;
    gs_slice_pool_free(idx: i64, cnt: i64);
    gs_slice_pool_regrow(len: i64, idx: i64, ol: i64, cnt: i64) -> i64;
}
pub unsafe fn gs_slice_pool_trim(nodes: Builder, tree: *mut c_void, data: *mut u8, len: i64, elem: i64, at: *const c_void) -> u8 {
    unsafe {
        let (at, h) = ((at as *const trees::gs_loc).read_unaligned(), nodes.header.read_unaligned());
        let mut hdr = trees::gs_rhdr { base: h.base, len: h.len };
        let mut stk = trees::gs_stack { top: nodes.top() };
        trees::gs_slice_pool_trim(trees::gs_rref { hdr: &mut hdr, stk: &mut stk }, tree, trees::sl_u8 { data, len }, elem, &at)
    }
}

// What `trees` asks for.
unsafe fn gosling_page() -> u64 {
    page() as u64
}
unsafe fn gosling_discard(start: u64, len: u64) -> c_int {
    unsafe { discard(start as usize, len as usize) as c_int }
}
type Text = *const c_char;
