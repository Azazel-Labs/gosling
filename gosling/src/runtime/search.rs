//! `find_any` and `find_pair` of Goose's std: the first byte that is in a set, or the first two at a
//! distance that are in two. Blocks of 16 bytes at a time, or 32 where the CPU has AVX2.

#![cfg_attr(not(any(target_arch = "x86_64", target_arch = "aarch64")), allow(dead_code, unused_macros))]

use core::ffi::c_void;

/// std's ByteSet. A block is compared with 1 to 3 `bytes` (kinds 1 to 3), or is in the range from
/// bytes[0] on that is bytes[1] long (4), either way round as `invert` has it; kind 0 is no byte, or
/// inverted all. All have the tables: bit k of lo[j] is the byte k * 16 + j, of hi[j] that and 128.
#[repr(C)]
#[derive(Clone, Copy)]
struct Set {
    members: [u8; 256],
    kind: u8,
    invert: u8,
    bytes: [u8; 3],
    lo: [u8; 16],
    hi: [u8; 16],
}

/// What a search does with a block: the test for one kind of set, in registers of W bytes.
trait Test: Copy {
    const W: usize;
    /// # Safety
    /// The CPU has what this is made of.
    unsafe fn new(s: &Set) -> Self;
    /// A bit for each of the W bytes at `p`, or as many bits as SHIFT says.
    const SHIFT: u32;
    /// # Safety
    /// As `new`, and `p` has W bytes.
    unsafe fn mask(self, p: *const u8) -> u64;
}

/// The first of `n` positions, W or more, for which `mask` has a bit. The rest is looked at as the last
/// whole block, without the positions seen before.
#[inline(always)]
fn blocks(n: usize, w: usize, shift: u32, mask: impl Fn(usize) -> u64) -> i64 {
    let mut i = 0;
    while i + w <= n {
        let m = mask(i);
        if m != 0 {
            return (i + (m.trailing_zeros() >> shift) as usize) as i64;
        }
        i += w;
    }
    if i < n {
        let m = mask(n - w) >> ((w - (n - i)) << shift);
        if m != 0 {
            return (i + (m.trailing_zeros() >> shift) as usize) as i64;
        }
    }
    -1
}
#[inline(always)]
unsafe fn any<T: Test>(p: &[u8], s: &Set) -> i64 {
    let t = unsafe { T::new(s) };
    blocks(p.len(), T::W, T::SHIFT, |i| unsafe { t.mask(p.as_ptr().add(i)) })
}
#[inline(always)]
unsafe fn pair<A: Test, B: Test>(p: &[u8], n: usize, a: &Set, d: usize, b: &Set) -> i64 {
    let (ta, tb) = unsafe { (A::new(a), B::new(b)) };
    blocks(n, A::W, A::SHIFT, |i| unsafe { ta.mask(p.as_ptr().add(i)) & tb.mask(p.as_ptr().add(i + d)) })
}

/// `any` and `pair` for every kind, or pair of kinds, of set, in functions with the features named.
macro_rules! searches { ($any:ident, $pair:ident, $by:ident, $tables:ident $(, $feature:literal)?) => {
    $(#[target_feature(enable = $feature)])?
    unsafe fn $any(p: &[u8], s: &Set) -> i64 {
        unsafe {
            match s.kind {
                1 => any::<$by<1>>(p, s),
                2 => any::<$by<2>>(p, s),
                3 => any::<$by<3>>(p, s),
                4 => any::<$by<4>>(p, s),
                _ => any::<$tables>(p, s),
            }
        }
    }
    $(#[target_feature(enable = $feature)])?
    unsafe fn $pair(p: &[u8], n: usize, a: &Set, d: usize, b: &Set) -> i64 {
        macro_rules! kinds { ($t:tt $m:ident) => { match b.kind {
            1 => pair::<$by<$t>, $by<1>>(p, n, a, d, b),
            2 => pair::<$by<$t>, $by<2>>(p, n, a, d, b),
            3 => pair::<$by<$t>, $by<3>>(p, n, a, d, b),
            _ => pair::<$by<$t>, $by<4>>(p, n, a, d, b),
        } } }
        unsafe {
            match a.kind {
                _ if a.kind == 5 || b.kind == 5 => pair::<$tables, $tables>(p, n, a, d, b),
                1 => kinds!(1 m),
                2 => kinds!(2 m),
                3 => kinds!(3 m),
                _ => kinds!(4 m),
            }
        }
    }
} }

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{Set, Test, any, pair};
    use core::arch::x86_64::*;

    const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

    macro_rules! tests { ($by:ident, $tables:ident, $v:ident, $w:literal, $load:ident, $set1:ident, $eq:ident, $or:ident, $xor:ident,
        $and:ident, $sub:ident, $min:ident, $srl:ident, $shuffle:ident, $movemask:ident, $same:expr) => {
        #[derive(Clone, Copy)]
        pub struct $by<const K: u8>([$v; 3], $v);
        impl<const K: u8> Test for $by<K> {
            const W: usize = $w;
            const SHIFT: u32 = 0;
            #[inline(always)]
            unsafe fn new(s: &Set) -> Self {
                unsafe { $by(s.bytes.map(|b| $set1(b as i8)), $set1(if s.invert != 0 { -1 } else { 0 })) }
            }
            #[inline(always)]
            unsafe fn mask(self, p: *const u8) -> u64 {
                unsafe {
                    let ([a, b, c], x) = (self.0, $load(p.cast()));
                    let r = match K {
                        1 => $eq(x, a),
                        2 => $or($eq(x, a), $eq(x, b)),
                        3 => $or($or($eq(x, a), $eq(x, b)), $eq(x, c)),
                        _ => {
                            let t = $sub(x, a);
                            $eq($min(t, b), t)
                        }
                    };
                    $movemask($xor(r, self.1)) as u32 as u64
                }
            }
        }
        #[derive(Clone, Copy)]
        pub struct $tables($v, $v, $v);
        impl Test for $tables {
            const W: usize = $w;
            const SHIFT: u32 = 0;
            #[inline(always)]
            unsafe fn new(s: &Set) -> Self {
                unsafe { $tables($same(s.lo), $same(s.hi), $same(BITS)) }
            }
            /// A lookup gives 0 for an index with its top bit set.
            #[inline(always)]
            unsafe fn mask(self, p: *const u8) -> u64 {
                unsafe {
                    let x = $load(p.cast());
                    let lo = $shuffle(self.0, x);
                    let hi = $shuffle(self.1, $xor(x, $set1(-128)));
                    let bit = $shuffle(self.2, $and($srl::<4>(x), $set1(7)));
                    $movemask($eq($and($or(lo, hi), bit), bit)) as u32 as u64
                }
            }
        }
    } }
    tests!(By16, Tables16, __m128i, 16, _mm_loadu_si128, _mm_set1_epi8, _mm_cmpeq_epi8, _mm_or_si128, _mm_xor_si128, _mm_and_si128,
        _mm_sub_epi8, _mm_min_epu8, _mm_srli_epi16, _mm_shuffle_epi8, _mm_movemask_epi8, |t: [u8; 16]| _mm_loadu_si128(t.as_ptr().cast()));
    tests!(By32, Tables32, __m256i, 32, _mm256_loadu_si256, _mm256_set1_epi8, _mm256_cmpeq_epi8, _mm256_or_si256, _mm256_xor_si256,
        _mm256_and_si256, _mm256_sub_epi8, _mm256_min_epu8, _mm256_srli_epi16, _mm256_shuffle_epi8, _mm256_movemask_epi8,
        |t: [u8; 16]| _mm256_broadcastsi128_si256(_mm_loadu_si128(t.as_ptr().cast())));
    searches!(any16, pair16, By16, Tables16, "ssse3");
    searches!(any32, pair32, By32, Tables32, "avx2");

    pub fn find_any(p: &[u8], s: &Set) -> Option<i64> {
        if p.len() >= 32 && is_x86_feature_detected!("avx2") {
            return Some(unsafe { any32(p, s) });
        }
        (p.len() >= 16 && is_x86_feature_detected!("ssse3")).then(|| unsafe { any16(p, s) })
    }
    pub fn find_pair(p: &[u8], n: usize, a: &Set, d: usize, b: &Set) -> Option<i64> {
        if n >= 32 && is_x86_feature_detected!("avx2") {
            return Some(unsafe { pair32(p, n, a, d, b) });
        }
        (n >= 16 && is_x86_feature_detected!("ssse3")).then(|| unsafe { pair16(p, n, a, d, b) })
    }
}
#[cfg(target_arch = "x86_64")]
use x86::{find_any, find_pair};

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arm {
    use super::{Set, Test, any, pair};
    use core::arch::aarch64::*;

    /// Four bits for each byte: NEON has no movemask, but it can halve 16-bit numbers.
    #[inline(always)]
    unsafe fn nibbles(m: uint8x16_t) -> u64 {
        unsafe { vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(m)))) }
    }
    #[derive(Clone, Copy)]
    pub struct By<const K: u8>([uint8x16_t; 3], uint8x16_t);
    impl<const K: u8> Test for By<K> {
        const W: usize = 16;
        const SHIFT: u32 = 2;
        #[inline(always)]
        unsafe fn new(s: &Set) -> Self {
            unsafe { By(s.bytes.map(|b| vdupq_n_u8(b)), vdupq_n_u8(if s.invert != 0 { 255 } else { 0 })) }
        }
        #[inline(always)]
        unsafe fn mask(self, p: *const u8) -> u64 {
            unsafe {
                let ([a, b, c], x) = (self.0, vld1q_u8(p));
                let r = match K {
                    1 => vceqq_u8(x, a),
                    2 => vorrq_u8(vceqq_u8(x, a), vceqq_u8(x, b)),
                    3 => vorrq_u8(vorrq_u8(vceqq_u8(x, a), vceqq_u8(x, b)), vceqq_u8(x, c)),
                    _ => vcleq_u8(vsubq_u8(x, a), b),
                };
                nibbles(veorq_u8(r, self.1))
            }
        }
    }
    #[derive(Clone, Copy)]
    pub struct Tables(uint8x16_t, uint8x16_t, uint8x16_t);
    impl Test for Tables {
        const W: usize = 16;
        const SHIFT: u32 = 2;
        #[inline(always)]
        unsafe fn new(s: &Set) -> Self {
            const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
            unsafe { Tables(vld1q_u8(s.lo.as_ptr()), vld1q_u8(s.hi.as_ptr()), vld1q_u8(BITS.as_ptr())) }
        }
        /// A lookup gives 0 for an index of 16 or more.
        #[inline(always)]
        unsafe fn mask(self, p: *const u8) -> u64 {
            unsafe {
                let (x, low) = (vld1q_u8(p), vdupq_n_u8(0x8f));
                let lo = vqtbl1q_u8(self.0, vandq_u8(x, low));
                let hi = vqtbl1q_u8(self.1, vandq_u8(veorq_u8(x, vdupq_n_u8(0x80)), low));
                let bit = vqtbl1q_u8(self.2, vshrq_n_u8::<4>(x));
                nibbles(vceqq_u8(vandq_u8(vorrq_u8(lo, hi), bit), bit))
            }
        }
    }
    searches!(any16, pair16, By, Tables);
    pub fn find_any(p: &[u8], s: &Set) -> Option<i64> {
        (p.len() >= 16).then(|| unsafe { any16(p, s) })
    }
    pub fn find_pair(p: &[u8], n: usize, a: &Set, d: usize, b: &Set) -> Option<i64> {
        (n >= 16).then(|| unsafe { pair16(p, n, a, d, b) })
    }
}
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use arm::{find_any, find_pair};

#[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_endian = "little"))))]
mod other {
    use super::Set;
    pub fn find_any(_: &[u8], _: &Set) -> Option<i64> {
        None
    }
    pub fn find_pair(_: &[u8], _: usize, _: &Set, _: usize, _: &Set) -> Option<i64> {
        None
    }
}
#[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_endian = "little"))))]
use other::{find_any, find_pair};

fn position(i: Option<usize>) -> i64 {
    i.map_or(-1, |i| i as i64)
}
fn scan_any(p: &[u8], s: &Set) -> i64 {
    match (p.len(), s.kind) {
        (0, _) => -1,
        (_, 0) => if s.invert != 0 { 0 } else { -1 },
        _ => find_any(p, s).unwrap_or_else(|| position(p.iter().position(|c| s.members[*c as usize] != 0))),
    }
}
fn scan_pair(p: &[u8], a: &Set, d: usize, b: &Set) -> i64 {
    // The positions both bytes fit at.
    let n = p.len() - d;
    match (a.kind, b.kind) {
        (0, _) => if a.invert != 0 { scan_any(&p[d..], b) } else { -1 },
        (_, 0) => if b.invert != 0 { scan_any(&p[..n], a) } else { -1 },
        _ => find_pair(p, n, a, d, b).unwrap_or_else(|| {
            position((0..n).position(|i| a.members[p[i] as usize] & b.members[p[i + d] as usize] != 0))
        }),
    }
}

/// # Safety
/// `p` has `n` bytes, and `set` is a ByteSet.
pub unsafe fn gs_scan_any(p: *const u8, n: i64, set: *const c_void) -> i64 {
    unsafe { scan_any(super::bytes(p, n), &*(set as *const Set)) }
}
/// # Safety
/// As `gs_scan_any`.
pub unsafe fn gs_scan_pair(p: *const u8, n: i64, a: *const c_void, d: i64, b: *const c_void) -> i64 {
    if d < 0 || d >= n {
        return -1;
    }
    unsafe { scan_pair(super::bytes(p, n), &*(a as *const Set), d as usize, &*(b as *const Set)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn set(kind: u8, invert: bool, bytes: [u8; 3]) -> Set {
        let mut s = Set { members: [0; 256], kind, invert: invert as u8, bytes, lo: [0; 16], hi: [0; 16] };
        for c in 0..=255u8 {
            let is = match kind {
                0 => false,
                1..=3 => bytes[..kind as usize].contains(&c),
                4 => c.wrapping_sub(bytes[0]) <= bytes[1],
                _ => c % 7 == 3 || c > 250,
            };
            if is != invert {
                s.members[c as usize] = 1;
                let t = if c < 128 { &mut s.lo } else { &mut s.hi };
                t[c as usize & 15] |= 1 << (c >> 4 & 7);
            }
        }
        s
    }
    #[test]
    fn searches_find_what_a_plain_loop_does() {
        let mut x = 7u32;
        let mut next = || {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) as u8
        };
        let sets: Vec<Set> = (0..=5).flat_map(|k| [false, true].map(|i| set(k, i, [next(), next(), next()]))).collect();
        for round in 0..if cfg!(miri) { 30 } else { 3000 } {
            let n = next() as usize % 100;
            // Mostly bytes that are in few of the sets, or nothing would be far in.
            let odd = [next(), next()];
            let p: Vec<u8> = (0..n).map(|_| if next() % 16 == 0 { next() } else { odd[round % 2] }).collect();
            for a in &sets {
                let plain = position(p.iter().position(|c| a.members[*c as usize] != 0));
                assert_eq!(scan_any(&p, a), plain, "{} {} {n}", a.kind, a.invert);
                for b in &sets {
                    let d = next() as usize % 20;
                    if d < n {
                        let plain = (0..n - d).position(|i| a.members[p[i] as usize] & b.members[p[i + d] as usize] != 0);
                        assert_eq!(scan_pair(&p, a, d, b), position(plain));
                    }
                }
            }
        }
    }
}
