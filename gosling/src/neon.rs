//! Goose's 128-bit lane code on ARM64.
//!
//! Goose writes it with SSE2's intrinsics, of which it uses about a hundred. These are they, by name,
//! in NEON's instructions: mostly one for one. Where an operation of Goose's takes SSE2 several and
//! NEON has one, `gosling-codegen` uses that instead (`arm.rs`), so what is here in more than one or
//! two instructions is rare in a loop. Shift counts and shuffles are constants to LLVM once inlined.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]
use core::arch::aarch64::*;
use core::mem::transmute;

pub type __m128i = int64x2_t;
pub type __m128 = float32x4_t;
pub type __m128d = float64x2_t;

macro_rules! ops { ($($name:ident($($a:ident: $t:ty),*) $(-> $r:ty)? = $e:expr;)*) => { $(
    #[inline(always)]
    pub unsafe fn $name($($a: $t),*) $(-> $r)? { unsafe { $e } }
)* } }
/// On two integer vectors, seen as another type.
macro_rules! int { ($($name:ident = $f:ident;)*) => { $(
    #[inline(always)]
    pub unsafe fn $name(a: __m128i, b: __m128i) -> __m128i { unsafe { transmute($f(transmute(a), transmute(b))) } }
)* } }
macro_rules! float { ($t:ty: $($name:ident = $f:ident;)*) => { $(
    #[inline(always)]
    pub unsafe fn $name(a: $t, b: $t) -> $t { unsafe { transmute($f(transmute(a), transmute(b))) } }
)* } }

int! {
    _mm_add_epi8 = vaddq_u8; _mm_add_epi16 = vaddq_u16; _mm_add_epi32 = vaddq_u32; _mm_add_epi64 = vaddq_u64;
    _mm_sub_epi8 = vsubq_u8; _mm_sub_epi16 = vsubq_u16; _mm_sub_epi32 = vsubq_u32; _mm_sub_epi64 = vsubq_u64;
    _mm_mullo_epi16 = vmulq_u16;
    _mm_and_si128 = vandq_u8; _mm_or_si128 = vorrq_u8; _mm_xor_si128 = veorq_u8;
    _mm_cmpeq_epi8 = vceqq_u8; _mm_cmpeq_epi16 = vceqq_u16; _mm_cmpeq_epi32 = vceqq_u32;
    _mm_cmpgt_epi8 = vcgtq_s8; _mm_cmpgt_epi16 = vcgtq_s16; _mm_cmpgt_epi32 = vcgtq_s32;
    _mm_unpacklo_epi8 = vzip1q_u8; _mm_unpacklo_epi16 = vzip1q_u16; _mm_unpacklo_epi32 = vzip1q_u32;
    _mm_unpacklo_epi64 = vzip1q_u64; _mm_unpackhi_epi64 = vzip2q_u64;
}
float! { __m128:
    _mm_add_ps = vaddq_f32; _mm_sub_ps = vsubq_f32; _mm_mul_ps = vmulq_f32; _mm_div_ps = vdivq_f32;
    _mm_and_ps = vandq_u8; _mm_or_ps = vorrq_u8; _mm_xor_ps = veorq_u8;
    _mm_cmpeq_ps = vceqq_f32; _mm_cmplt_ps = vcltq_f32; _mm_cmpgt_ps = vcgtq_f32; _mm_cmpge_ps = vcgeq_f32;
    _mm_unpacklo_ps = vzip1q_f32; _mm_unpackhi_ps = vzip2q_f32;
}
float! { __m128d:
    _mm_add_pd = vaddq_f64; _mm_sub_pd = vsubq_f64; _mm_mul_pd = vmulq_f64; _mm_div_pd = vdivq_f64;
    _mm_and_pd = vandq_u8; _mm_or_pd = vorrq_u8; _mm_xor_pd = veorq_u8;
    _mm_cmpeq_pd = vceqq_f64; _mm_cmplt_pd = vcltq_f64; _mm_cmpgt_pd = vcgtq_f64; _mm_cmpge_pd = vcgeq_f64;
    _mm_unpacklo_pd = vzip1q_f64; _mm_unpackhi_pd = vzip2q_f64;
}

/// All of a lane is its sign, or a count past its width shifts everything out, as SSE2 has it.
macro_rules! shift { ($($name:ident, $imm:ident: $f:ident($t:ty, $dup:ident), $sign:tt, $bits:literal;)*) => { $(
    #[inline(always)]
    pub unsafe fn $imm(a: __m128i, n: i32) -> __m128i {
        let n = if n as u32 > $bits { $bits } else { n };
        unsafe { transmute($f(transmute(a), $dup(shift!($sign n) as $t))) }
    }
    #[inline(always)]
    pub unsafe fn $name(a: __m128i, n: __m128i) -> __m128i {
        unsafe {
            let n = vgetq_lane_s64::<0>(n);
            $imm(a, if n as u64 > $bits { $bits } else { n as i32 })
        }
    }
)* }; (- $n:ident) => { -$n }; (+ $n:ident) => { $n } }
shift! {
    _mm_sll_epi16, _mm_slli_epi16: vshlq_u16(i16, vdupq_n_s16), +, 16;
    _mm_sll_epi32, _mm_slli_epi32: vshlq_u32(i32, vdupq_n_s32), +, 32;
    _mm_sll_epi64, _mm_slli_epi64: vshlq_u64(i64, vdupq_n_s64), +, 64;
    _mm_srl_epi16, _mm_srli_epi16: vshlq_u16(i16, vdupq_n_s16), -, 16;
    _mm_srl_epi32, _mm_srli_epi32: vshlq_u32(i32, vdupq_n_s32), -, 32;
    _mm_srl_epi64, _mm_srli_epi64: vshlq_u64(i64, vdupq_n_s64), -, 64;
    _mm_sra_epi16, _mm_srai_epi16: vshlq_s16(i16, vdupq_n_s16), -, 16;
    _mm_sra_epi32, _mm_srai_epi32: vshlq_s32(i32, vdupq_n_s32), -, 32;
}

ops! {
    _mm_setzero_si128() -> __m128i = vdupq_n_s64(0);
    _mm_set1_epi8(x: core::ffi::c_char) -> __m128i = transmute(vdupq_n_s8(x as i8));
    _mm_setzero_ps() -> __m128 = vdupq_n_f32(0.0);
    _mm_setzero_pd() -> __m128d = vdupq_n_f64(0.0);
    _mm_set1_epi16(x: i16) -> __m128i = transmute(vdupq_n_s16(x));
    _mm_set1_epi32(x: i32) -> __m128i = transmute(vdupq_n_s32(x));
    _mm_set1_epi64x(x: i64) -> __m128i = vdupq_n_s64(x);
    _mm_set1_ps(x: f32) -> __m128 = vdupq_n_f32(x);
    _mm_set1_pd(x: f64) -> __m128d = vdupq_n_f64(x);
    _mm_setr_epi32(a: i32, b: i32, c: i32, d: i32) -> __m128i = transmute([a, b, c, d]);
    _mm_set_epi32(d: i32, c: i32, b: i32, a: i32) -> __m128i = transmute([a, b, c, d]);
    _mm_set_epi64x(b: i64, a: i64) -> __m128i = transmute([a, b]);
    _mm_setr_ps(a: f32, b: f32, c: f32, d: f32) -> __m128 = transmute([a, b, c, d]);
    _mm_setr_pd(a: f64, b: f64) -> __m128d = transmute([a, b]);
    _mm_cvtsi32_si128(x: i32) -> __m128i = transmute(vsetq_lane_s32::<0>(x, vdupq_n_s32(0)));
    _mm_cvtsi128_si32(x: __m128i) -> i32 = vgetq_lane_s32::<0>(transmute(x));
    _mm_cvtsi128_si64(x: __m128i) -> i64 = vgetq_lane_s64::<0>(x);

    _mm_castpd_si128(x: __m128d) -> __m128i = transmute(x);
    _mm_castps_si128(x: __m128) -> __m128i = transmute(x);
    _mm_castsi128_ps(x: __m128i) -> __m128 = transmute(x);
    _mm_castsi128_pd(x: __m128i) -> __m128d = transmute(x);
    _mm_castps_pd(x: __m128) -> __m128d = transmute(x);
    _mm_castpd_ps(x: __m128d) -> __m128 = transmute(x);

    _mm_loadu_si128(p: *const __m128i) -> __m128i = transmute(vld1q_u8(p as *const u8));
    _mm_loadu_ps(p: *const f32) -> __m128 = transmute(vld1q_u8(p as *const u8));
    _mm_loadu_pd(p: *const f64) -> __m128d = transmute(vld1q_u8(p as *const u8));
    _mm_storeu_si128(p: *mut __m128i, x: __m128i) = vst1q_u8(p as *mut u8, transmute(x));
    _mm_storeu_ps(p: *mut f32, x: __m128) = vst1q_u8(p as *mut u8, transmute(x));
    _mm_storeu_pd(p: *mut f64, x: __m128d) = vst1q_u8(p as *mut u8, transmute(x));
    _mm_loadl_epi64(p: *const __m128i) -> __m128i = transmute([(p as *const i64).read_unaligned(), 0]);
    _mm_storel_epi64(p: *mut __m128i, x: __m128i) = (p as *mut i64).write_unaligned(vgetq_lane_s64::<0>(x));
    _mm_cvtsd_f64(x: __m128d) -> f64 = vgetq_lane_f64::<0>(x);
    _mm_cvtss_f32(x: __m128) -> f32 = vgetq_lane_f32::<0>(x);
    // The upper halves: b's, then a's.
    _mm_movehl_ps(a: __m128, b: __m128) -> __m128 = transmute(vzip2q_f64(transmute(b), transmute(a)));

    _mm_andnot_si128(a: __m128i, b: __m128i) -> __m128i = vbicq_s64(b, a);
    _mm_andnot_ps(a: __m128, b: __m128) -> __m128 = transmute(vbicq_s64(transmute(b), transmute(a)));
    _mm_andnot_pd(a: __m128d, b: __m128d) -> __m128d = transmute(vbicq_s64(transmute(b), transmute(a)));
    _mm_cmpneq_ps(a: __m128, b: __m128) -> __m128 = transmute(vmvnq_u32(vceqq_f32(a, b)));
    _mm_cmpneq_pd(a: __m128d, b: __m128d) -> __m128d = transmute(vmvnq_u8(transmute(vceqq_f64(a, b))));
    _mm_sqrt_ps(a: __m128) -> __m128 = vsqrtq_f32(a);
    _mm_sqrt_pd(a: __m128d) -> __m128d = vsqrtq_f64(a);

    _mm_packs_epi32(a: __m128i, b: __m128i) -> __m128i =
        transmute(vcombine_s16(vqmovn_s32(transmute(a)), vqmovn_s32(transmute(b))));
    _mm_packs_epi16(a: __m128i, b: __m128i) -> __m128i =
        transmute(vcombine_s8(vqmovn_s16(transmute(a)), vqmovn_s16(transmute(b))));
    _mm_packus_epi16(a: __m128i, b: __m128i) -> __m128i =
        transmute(vcombine_u8(vqmovun_s16(transmute(a)), vqmovun_s16(transmute(b))));
    _mm_mul_epu32(a: __m128i, b: __m128i) -> __m128i =
        transmute(vmull_u32(vmovn_u64(transmute(a)), vmovn_u64(transmute(b))));

    _mm_cvtepi32_ps(a: __m128i) -> __m128 = vcvtq_f32_s32(transmute(a));
    _mm_cvtepi32_pd(a: __m128i) -> __m128d = vcvtq_f64_s64(vmovl_s32(vget_low_s32(transmute(a))));
    // Out of range these stop at the last number where SSE2 has the least. Goose looks first.
    _mm_cvttps_epi32(a: __m128) -> __m128i = transmute(vcvtq_s32_f32(a));
    _mm_cvttpd_epi32(a: __m128d) -> __m128i =
        transmute(vcombine_s32(vqmovn_s64(vcvtq_s64_f64(a)), vdup_n_s32(0)));
    _mm_cvtps_pd(a: __m128) -> __m128d = vcvt_f64_f32(vget_low_f32(a));
    _mm_cvtpd_ps(a: __m128d) -> __m128 = vcombine_f32(vcvt_f32_f64(a), vdup_n_f32(0.0));

    _mm_movemask_epi8(a: __m128i) -> i32 = bits8(vcltzq_s8(transmute(a))) as i32;
    _mm_movemask_ps(a: __m128) -> i32 = bits32(vreinterpretq_u32_s32(vshrq_n_s32::<31>(transmute(a)))) as i32;
    _mm_movemask_pd(a: __m128d) -> i32 = bits64(vreinterpretq_u64_s64(vshrq_n_s64::<63>(transmute(a)))) as i32;
}

/// The bits of `a` where `m` has ones, else those of `b`.
#[inline(always)]
pub unsafe fn pick(m: uint32x4_t, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
    unsafe { vbslq_u32(m, a, b) }
}

/// Four elements of 32 bits, wherever they are.
#[inline(always)]
pub unsafe fn gather32(p: *const u32, i: [isize; 4]) -> uint32x4_t {
    unsafe {
        let at = |k: usize| p.wrapping_offset(i[k]).read_unaligned();
        let r = vsetq_lane_u32::<0>(at(0), vdupq_n_u32(0));
        let r = vsetq_lane_u32::<1>(at(1), r);
        let r = vsetq_lane_u32::<2>(at(2), r);
        vsetq_lane_u32::<3>(at(3), r)
    }
}

/// One bit for each lane of a mask, the lanes of which are all ones or zero.
#[inline(always)]
pub unsafe fn bits8(m: uint8x16_t) -> u64 {
    unsafe {
        let one = vandq_u8(m, transmute([1u8, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128]));
        let two = vpaddq_u8(one, one);
        let four = vpaddq_u8(two, two);
        vgetq_lane_u16::<0>(transmute(vpaddq_u8(four, four))) as u64
    }
}
#[inline(always)]
pub unsafe fn bits16(m: uint16x8_t) -> u64 {
    unsafe { vaddvq_u16(vandq_u16(m, transmute([1u16, 2, 4, 8, 16, 32, 64, 128]))) as u64 }
}
#[inline(always)]
pub unsafe fn bits32(m: uint32x4_t) -> u64 {
    unsafe { vaddvq_u32(vandq_u32(m, transmute([1u32, 2, 4, 8]))) as u64 }
}
#[inline(always)]
pub unsafe fn bits64(m: uint64x2_t) -> u64 {
    unsafe { vaddvq_u64(vandq_u64(m, transmute([1u64, 2]))) }
}

#[inline(always)]
pub unsafe fn _mm_shuffle_epi32(a: __m128i, how: i32) -> __m128i {
    unsafe {
        let v: uint32x4_t = transmute(a);
        transmute(match how & 0xff {
            0x00 => vdupq_laneq_u32::<0>(v),
            0x55 => vdupq_laneq_u32::<1>(v),
            0xaa => vdupq_laneq_u32::<2>(v),
            0xff => vdupq_laneq_u32::<3>(v),
            0xa0 => vtrn1q_u32(v, v),
            0xf5 => vtrn2q_u32(v, v),
            0xb1 => vrev64q_u32(v),
            how => {
                let l: [u32; 4] = transmute(v);
                transmute([l[how as usize & 3], l[how as usize >> 2 & 3], l[how as usize >> 4 & 3], l[how as usize >> 6 & 3]])
            }
        })
    }
}
#[inline(always)]
pub unsafe fn _mm_shuffle_ps(a: __m128, b: __m128, how: i32) -> __m128 {
    unsafe {
        match how & 0xff {
            0x88 => vuzp1q_f32(a, b),
            0xdd => vuzp2q_f32(a, b),
            how => {
                let (x, y): ([f32; 4], [f32; 4]) = (transmute(a), transmute(b));
                transmute([x[how as usize & 3], x[how as usize >> 2 & 3], y[how as usize >> 4 & 3], y[how as usize >> 6 & 3]])
            }
        }
    }
}
#[inline(always)]
pub unsafe fn _mm_srli_si128(a: __m128i, n: i32) -> __m128i {
    macro_rules! by { ($($k:literal)*) => { unsafe {
        let (v, z) = (transmute(a), vdupq_n_u8(0));
        transmute(match n { 0 => v, $($k => vextq_u8::<$k>(v, z),)* _ => z })
    } } }
    by!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)
}

/// `a / d`, rounded towards zero, by way of a multiplication. `d` is not 0 or -1, and a constant in
/// most loops, where all but three or four instructions are then done by LLVM.
#[inline(always)]
pub unsafe fn div_i32(a: __m128i, d: i32) -> __m128i {
    unsafe {
        let ad = d.unsigned_abs();
        if ad.is_power_of_two() {
            let k = ad.trailing_zeros() as i32;
            let a: int32x4_t = transmute(a);
            // As much as makes a negative number round up.
            let bias = vshlq_u32(vreinterpretq_u32_s32(vshrq_n_s32::<31>(a)), vdupq_n_s32(k - 32));
            let q = vshlq_s32(vaddq_s32(a, vreinterpretq_s32_u32(bias)), vdupq_n_s32(-k));
            return transmute(if d < 0 { vnegq_s32(q) } else { q });
        }
        // 2^(31 + l) / d, rounded up, has 32 bits, and is right for every 31-bit number.
        let l = 32 - (ad - 1).leading_zeros();
        let m = ((1u64 << (31 + l)) / ad as u64 + 1) as u32 as i32;
        let v: int32x4_t = transmute(a);
        let m = vdupq_n_s32(m);
        let (lo, hi) = (vmull_s32(vget_low_s32(v), vget_low_s32(m)), vmull_high_s32(v, m));
        // `m` is meant as unsigned, and has its top bit set.
        let h = vaddq_s32(vuzp2q_s32(vreinterpretq_s32_s64(lo), vreinterpretq_s32_s64(hi)), v);
        let q = vsubq_s32(vshlq_s32(h, vdupq_n_s32(1 - l as i32)), vshrq_n_s32::<31>(v));
        transmute(if d < 0 { vnegq_s32(q) } else { q })
    }
}
/// The same for unsigned numbers; `d` is not 0.
#[inline(always)]
pub unsafe fn div_u32(a: __m128i, d: u32) -> __m128i {
    unsafe {
        let v: uint32x4_t = transmute(a);
        if d.is_power_of_two() {
            return transmute(vshlq_u32(v, vdupq_n_s32(-(d.trailing_zeros() as i32))));
        }
        // 2^(32 + l) / d, rounded up, has 33 bits. The top one is made up for by the halving below.
        let l = 32 - (d - 1).leading_zeros();
        let m = vdupq_n_u32(((1u128 << (32 + l)) / d as u128 + 1) as u32);
        let (lo, hi) = (vmull_u32(vget_low_u32(v), vget_low_u32(m)), vmull_high_u32(v, m));
        let h = vuzp2q_u32(vreinterpretq_u32_u64(lo), vreinterpretq_u32_u64(hi));
        let t = vaddq_u32(vshrq_n_u32::<1>(vsubq_u32(v, h)), h);
        transmute(vshlq_u32(t, vdupq_n_s32(1 - l as i32)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn divisions() {
        let xs = [0, 1, -1, 2, 5, -7, 99, 100, 101, i32::MAX, i32::MIN, i32::MIN + 1, 1 << 30, -(1 << 30), 123456789, -987654321];
        for d in [1, 2, 3, 5, 7, 10, 16, 100, 641, 65537, 1 << 30, i32::MAX, i32::MAX - 1, i32::MIN, -2, -3, -10, -1000003] {
            for x in xs.chunks(4) {
                let x: [i32; 4] = x.try_into().unwrap();
                let q: [i32; 4] = unsafe { transmute(div_i32(transmute(x), d)) };
                assert_eq!(q, x.map(|x| x.wrapping_div(d)), "{x:?} / {d}");
                let (x, d) = (x.map(|x| x as u32), d as u32);
                let q: [u32; 4] = unsafe { transmute(div_u32(transmute(x), d)) };
                assert_eq!(q, x.map(|x| x / d), "{x:?} / {d}");
            }
        }
    }
    #[test]
    fn shifts_and_shuffles_are_sse2s() {
        unsafe {
            let a: __m128i = transmute([0x80000001u32, 2, 0xfffffff0, 7]);
            let c = |n: i64| -> __m128i { transmute([n, 0]) };
            let u = |x: __m128i| -> [u32; 4] { transmute(x) };
            assert_eq!(u(_mm_srl_epi32(a, c(32))), [0; 4]);
            assert_eq!(u(_mm_srl_epi32(a, c(4))), [0x8000000, 0, 0xfffffff, 0]);
            assert_eq!(u(_mm_sra_epi32(a, c(99))), [!0, 0, !0, 0]);
            assert_eq!(u(_mm_sll_epi32(a, c(1))), [2, 4, 0xffffffe0, 14]);
            assert_eq!(u(_mm_sll_epi32(a, c(1 << 40))), [0; 4]);
            assert_eq!(u(_mm_shuffle_epi32(a, 0x1b)), [7, 0xfffffff0, 2, 0x80000001]);
            assert_eq!(u(_mm_shuffle_epi32(a, 0x08)), [0x80000001, 0xfffffff0, 0x80000001, 0x80000001]);
            assert_eq!(u(_mm_srli_si128(a, 12)), [7, 0, 0, 0]);
            assert_eq!(_mm_movemask_epi8(a), 0x0f08 | 0x0);
            assert_eq!(_mm_movemask_ps(transmute(a)), 5);
            assert_eq!(_mm_movemask_pd(transmute(a)), 0);
            assert_eq!(_mm_cvtsi128_si32(a), 0x80000001u32 as i32);
        }
    }
}
