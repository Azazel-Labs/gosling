//! The end of what fails: a Rust panic, with Goose's words and the place in the Goose source.

use super::Text;
use core::ffi::{CStr, c_int};
use std::fmt::Display;

const MESSAGES: [&str; 25] = [
    "limited array capacity exceeded",
    "slice bounds out of range",
    "relative reference offset overflow",
    "assert failed",
    "invalid capacity",
    "resize growth requires a fill value",
    "resize to a negative length",
    "pop on empty array",
    "thread_wait on an unknown thread id",
    "thread_wait on the current thread",
    "corrupt ADT tag",
    "serialization needs a little-endian host (not supported yet)",
    "invalid slice length",
    "slice not from this pool",
    "non-null relative reference encodes as null",
    "pop_n count negative or beyond the array's length",
    "queue limit of zero or less",
    "invalid array length",
    "slice not within this array",
    "slice pool span tree is corrupt",
    "resume of a coroutine that has finished",
    "resume of a corrupt coroutine frame",
    "a coroutine was resumed with an answer its yield does not accept",
    "chunk index out of range",
    "chunk_at bounds are not non-decreasing within the array",
];
pub(crate) const THREAD_ID: c_int = 8;
pub(crate) const THREAD_SELF: c_int = 9;
pub(crate) const QUEUE_LIMIT: c_int = 16;
const CHUNK: c_int = 23;
const CHUNK_BOUNDS: c_int = 24;

/// Every failed check ends up here.
#[cold]
#[inline(never)]
pub fn fail(message: &str) -> ! {
    let text = format!("goose: {message}");
    if crate::__rt::threads::quiet() {
        std::panic::resume_unwind(Box::new(text))
    }
    std::panic::panic_any(text)
}

unsafe fn text<'a>(s: Text) -> std::borrow::Cow<'a, str> {
    unsafe { CStr::from_ptr(s) }.to_string_lossy()
}
#[cold]
unsafe fn fail_at(message: impl Display, file: Text, line: c_int) -> ! {
    if file.is_null() {
        fail(&message.to_string())
    }
    fail(&format!("{message} ({}:{line})", unsafe { text(file) }))
}

#[cold]
pub unsafe fn gs_panic(message: Text) -> ! {
    fail(&unsafe { text(message) })
}
#[cold]
pub unsafe fn gs_abort(err: c_int, file: Text, line: c_int) -> ! {
    unsafe { fail_at(MESSAGES[err as usize], file, line) }
}
#[cold]
pub unsafe fn gs_abort_msg(p: *const u8, len: i64, file: Text, line: c_int) -> ! {
    unsafe { fail_at(String::from_utf8_lossy(super::bytes(p, len)), file, line) }
}
#[cold]
pub unsafe fn gs_idxfail(i: i64, n: i64, file: Text, line: c_int) -> ! {
    unsafe { fail_at(format_args!("index {i} out of bounds (length {n})"), file, line) }
}
#[cold]
pub unsafe fn gs_divfail(file: Text, line: c_int) -> ! {
    unsafe { fail_at("division by zero", file, line) }
}
#[cold]
pub unsafe fn gs_divovf(file: Text, line: c_int) -> ! {
    unsafe { fail_at("integer overflow in division", file, line) }
}
#[cold]
pub unsafe fn gs_ovf(a: i64, op: Text, b: i64, ty: Text, file: Text, line: c_int) -> ! {
    unsafe { fail_at(format_args!("integer overflow (debug): {a} {} {b} at {}", text(op), text(ty)), file, line) }
}
#[cold]
pub unsafe fn gs_ovf_neg(a: i64, ty: Text, file: Text, line: c_int) -> ! {
    unsafe { fail_at(format_args!("integer overflow (debug): -({a}) at {}", text(ty)), file, line) }
}
#[cold]
unsafe fn conversion(why: Text, value: impl Display, ty: Text, file: Text, line: c_int) -> ! {
    unsafe { fail_at(format_args!("as conversion {} (debug): {value} as {}", text(why), text(ty)), file, line) }
}
#[cold]
pub unsafe fn gs_asfail_i(why: Text, v: i64, ty: Text, file: Text, line: c_int) -> ! {
    unsafe { conversion(why, v, ty, file, line) }
}
#[cold]
pub unsafe fn gs_asfail_u(why: Text, v: u64, ty: Text, file: Text, line: c_int) -> ! {
    unsafe { conversion(why, v, ty, file, line) }
}
#[cold]
pub unsafe fn gs_asfail_f(why: Text, v: f64, f32: c_int, ty: Text, file: Text, line: c_int) -> ! {
    let mut b = [0u8; 32];
    unsafe {
        let n = if f32 != 0 { super::gs_fmt_f32(b.as_mut_ptr(), v as f32) } else { super::gs_fmt_f64(b.as_mut_ptr(), v) };
        conversion(why, String::from_utf8_lossy(&b[..n as usize]), ty, file, line)
    }
}

/// Part `k` of `n` of an array of `len`: the first ones are one longer where it does not come out even.
pub unsafe fn gs_chunk(len: i64, k: i64, n: i64, lo: *mut i64, hi: *mut i64, file: Text, line: c_int) {
    unsafe {
        if n <= 0 || k < 0 || k >= n {
            gs_abort(CHUNK, file, line);
        }
        let (base, rem) = (len / n, len % n);
        let at = k * base + k.min(rem);
        lo.write_unaligned(at);
        hi.write_unaligned(at + base + (k < rem) as i64);
    }
}
pub unsafe fn gs_chunk_bounds(len: i64, bounds: *const i64, n: i64, file: Text, line: c_int) {
    if n < 2 {
        return; // There is no part, which the call itself finds.
    }
    unsafe {
        let at = |i: i64| bounds.offset(i as isize).read_unaligned();
        if at(0) < 0 || at(n - 1) > len || (1..n).any(|i| at(i) < at(i - 1)) {
            gs_abort(CHUNK_BOUNDS, file, line);
        }
    }
}
pub unsafe fn gs_chunk_at(
    len: i64, bounds: *const i64, n: i64, k: i64, checked: c_int, lo: *mut i64, hi: *mut i64, file: Text, line: c_int,
) {
    unsafe {
        if k < 0 || k >= n - 1 {
            gs_abort(CHUNK, file, line);
        }
        if checked == 0 {
            gs_chunk_bounds(len, bounds, n, file, line);
        }
        lo.write_unaligned(bounds.offset(k as isize).read_unaligned());
        hi.write_unaligned(bounds.offset(k as isize + 1).read_unaligned());
    }
}
