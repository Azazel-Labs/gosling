//! The text of numbers, as Goose prints them. Every `dst` has room for the longest there is.

use std::io::Write;

const PAIRS: &[u8; 200] = b"00010203040506070809101112131415161718192021222324252627282930313233343536373839\
40414243444546474849505152535455565758596061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

fn count(mut v: u64) -> usize {
    let mut n = 1;
    loop {
        match v {
            0..10 => return n,
            10..100 => return n + 1,
            100..1000 => return n + 2,
            1000..10000 => return n + 3,
            _ => (v, n) = (v / 10000, n + 4),
        }
    }
}

pub unsafe fn gs_fmt_u64(dst: *mut u8, mut v: u64) -> i64 {
    let n = count(v);
    let (mut b, mut at) = ([0u8; 20], n);
    while v >= 100 {
        let r = (v % 100) as usize * 2;
        v /= 100;
        at -= 2;
        b[at..at + 2].copy_from_slice(&PAIRS[r..r + 2]);
    }
    if v >= 10 {
        b[..2].copy_from_slice(&PAIRS[v as usize * 2..v as usize * 2 + 2]);
    } else {
        b[0] = b'0' + v as u8;
    }
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), dst, n) };
    n as i64
}

pub unsafe fn gs_fmt_i64(dst: *mut u8, v: i64) -> i64 {
    unsafe {
        if v >= 0 {
            return gs_fmt_u64(dst, v as u64);
        }
        *dst = b'-';
        1 + gs_fmt_u64(dst.add(1), v.unsigned_abs())
    }
}

/// The fewest digits that read back as `v`, which is above 0 and finite, nearest to it, and of two as
/// near the even one; and where the point is: the number is 0.d1d2.. * 10^point.
fn digits<T: core::fmt::LowerExp + core::str::FromStr + PartialEq + Copy + Into<f64>>(v: T) -> ([u8; 20], usize, i32) {
    let (mut d, n, point) = shortest(v);
    // Rust rounds a tie up. In one, v lies in the middle between two numbers of n digits.
    if d[n - 1] & 1 == 1 && halfway(v.into(), point - n as i32) {
        d[n - 1] -= 1;
        let mut text = [0u8; 40];
        let mut rest = &mut text[..];
        let digits = core::str::from_utf8(&d[..n]).unwrap();
        write!(rest, "{digits}e{}", point - n as i32).unwrap();
        let left = rest.len();
        // Below a power of two the next float is nearer, and may be what this reads as.
        if core::str::from_utf8(&text[..40 - left]).unwrap().parse::<T>().ok() != Some(v) {
            d[n - 1] += 1;
        }
    }
    (d, n, point)
}

/// Whether v is an odd multiple of half of 10^z. With m odd and v = m * 2^e, that is 5^z * 2^(z - 1)
/// times an odd number.
fn halfway(v: f64, z: i32) -> bool {
    let b = v.to_bits();
    let (exp, frac) = ((b >> 52) as i32 & 0x7ff, b & ((1 << 52) - 1));
    let m = if exp == 0 { frac } else { frac | 1 << 52 };
    let e = exp.max(1) - 1075 + m.trailing_zeros() as i32;
    e == z - 1 && (z <= 0 || z <= 22 && (m >> m.trailing_zeros()) % 5u64.pow(z as u32) == 0)
}

fn shortest(v: impl core::fmt::LowerExp) -> ([u8; 20], usize, i32) {
    let mut text = [0u8; 40];
    let mut rest = &mut text[..];
    write!(rest, "{v:e}").unwrap();
    let left = rest.len();
    let text = &text[..40 - left];
    let e = text.iter().position(|c| *c == b'e').unwrap();
    let (mut d, mut n) = ([0u8; 20], 0);
    for &c in text[..e].iter().filter(|c| c.is_ascii_digit()) {
        d[n] = c;
        n += 1;
    }
    let exp: i32 = core::str::from_utf8(&text[e + 1..]).unwrap().parse().unwrap();
    (d, n, exp + 1)
}

/// Laid out as C's %g does at a precision of 15, or of all digits if there are more, but a whole
/// number still reads as a float: 1.0.
fn float(v: f64, d: impl FnOnce() -> ([u8; 20], usize, i32)) -> ([u8; 40], usize) {
    let mut out = [0u8; 40];
    let mut w = &mut out[..];
    let mut put = |b: &[u8]| w.write_all(b).unwrap();
    if v.is_nan() {
        put(b"nan");
    } else {
        if v.is_sign_negative() {
            put(b"-");
        }
        if v.is_infinite() {
            put(b"inf");
        } else if v == 0.0 {
            put(b"0.0");
        } else {
            let (d, n, point) = d();
            let (d, x) = (&d[..n], point - 1);
            if x < -4 || x >= n.max(15) as i32 {
                put(&d[..1]);
                if n > 1 {
                    put(b".");
                    put(&d[1..]);
                }
                write!(w, "e{}{:02}", if x < 0 { '-' } else { '+' }, x.unsigned_abs()).unwrap();
            } else if x < 0 {
                put(b"0.");
                put(&b"0000"[..(-1 - x) as usize]);
                put(d);
            } else {
                let whole = x as usize + 1;
                if n <= whole {
                    put(d);
                    put(&b"0000000000000000000"[..whole - n]);
                    put(b".0");
                } else {
                    put(&d[..whole]);
                    put(b".");
                    put(&d[whole..]);
                }
            }
        }
    }
    let left = w.len();
    (out, 40 - left)
}

unsafe fn copy(dst: *mut u8, (b, n): ([u8; 40], usize)) -> i64 {
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), dst, n) };
    n as i64
}
pub unsafe fn gs_fmt_f64(dst: *mut u8, v: f64) -> i64 {
    unsafe { copy(dst, float(v, || digits(v.abs()))) }
}
/// The digits are the f32's own: 0.1 is 0.1, not what the f64 next to it would be.
pub unsafe fn gs_fmt_f32(dst: *mut u8, v: f32) -> i64 {
    unsafe { copy(dst, float(v as f64, || digits(v.abs()))) }
}
pub unsafe fn gs_f64_digits(v: f64, dig: *mut u8, len: i64, point: *mut i64) -> i64 {
    if !v.is_finite() || v == 0.0 {
        return 0;
    }
    let (d, n, k) = digits(v.abs());
    let n = n.min(len.max(0) as usize);
    unsafe {
        core::ptr::copy_nonoverlapping(d.as_ptr(), dig, n);
        point.write_unaligned(k as i64);
    }
    n as i64
}

pub unsafe fn gs_fmt_bool(dst: *mut u8, v: i64) -> i64 {
    let s: &[u8] = if v != 0 { b"true" } else { b"false" };
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len()) };
    s.len() as i64
}

pub unsafe fn gs_fmt_quoted(dst: *mut u8, s: *const u8, n: i64) -> i64 {
    let mut d = dst;
    let mut put = |c: u8| unsafe {
        *d = c;
        d = d.add(1);
    };
    put(b'"');
    for &c in unsafe { super::bytes(s, n) } {
        let escaped = match c {
            b'"' | b'\\' => c,
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            _ => {
                put(c);
                continue;
            }
        };
        put(b'\\');
        put(escaped);
    }
    put(b'"');
    unsafe { d.offset_from(dst) as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn f64s(v: f64) -> String {
        let mut b = [0; 40];
        let n = unsafe { gs_fmt_f64(b.as_mut_ptr(), v) };
        String::from_utf8(b[..n as usize].to_vec()).unwrap()
    }
    #[test]
    fn floats() {
        let all = [
            (0.0, "0.0"), (-0.0, "-0.0"), (1.0, "1.0"), (-2.5, "-2.5"), (0.1, "0.1"), (1e14, "100000000000000.0"), (1e15, "1e+15"),
            (1e16, "1e+16"), (123456789012345680.0, "1.2345678901234568e+17"), (0.0001, "0.0001"), (0.00001, "1e-05"),
            (5e-324, "5e-324"), (f64::MAX, "1.7976931348623157e+308"), (f64::INFINITY, "inf"), (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"), (-f64::NAN, "nan"), (1.5e-7, "1.5e-07"), (1234567890123456.0, "1234567890123456.0"),
        ];
        for (v, s) in all {
            assert_eq!(f64s(v), s);
        }
    }
    #[test]
    fn integers() {
        for v in [0, 7, -7, 10, 99, 100, 12345, i64::MAX, i64::MIN, 1_000_000_000_000] {
            let mut b = [0; 24];
            let n = unsafe { gs_fmt_i64(b.as_mut_ptr(), v) } as usize;
            assert_eq!(core::str::from_utf8(&b[..n]).unwrap(), v.to_string());
        }
    }
}
