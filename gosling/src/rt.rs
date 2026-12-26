//! Support for the generated code. Not a public interface.
use core::ffi::c_void;
use core::mem::MaybeUninit;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[path = "neon.rs"]
pub mod neon;
#[path = "threads.rs"]
pub mod threads;

#[path = "runtime/mod.rs"]
pub mod runtime;
pub use runtime::*;
pub use crate::view::{fill_view, Memory, Place, View};

/// Which version of a `simd` function this CPU runs: 0 baseline, 1 AVX2, 2 AVX-512, the levels
/// Goose has. GOSLING_SIMD in the environment lowers it, for testing.
#[inline]
pub fn simd_level() -> i32 {
    use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
    static LEVEL: AtomicI32 = AtomicI32::new(-1);
    #[cold]
    fn detect() -> i32 {
        #[cfg(target_arch = "x86_64")]
        macro_rules! has { ($($f:tt)*) => { $(std::arch::is_x86_feature_detected!($f))&&* } }
        #[cfg(target_arch = "x86_64")]
        let l = if !has!("avx2" "fma" "bmi1" "bmi2" "lzcnt" "popcnt") {
            0
        } else if !has!("avx512f" "avx512dq" "avx512cd" "avx512bw" "avx512vl") {
            1
        } else {
            2
        };
        #[cfg(not(target_arch = "x86_64"))]
        let l = 0;
        let cap = std::env::var("GOSLING_SIMD").ok().and_then(|s| s.parse().ok()).unwrap_or(l);
        let l = l.min(cap).max(0);
        LEVEL.store(l, Relaxed);
        l
    }
    match LEVEL.load(Relaxed) {
        -1 => detect(),
        l => l,
    }
}

/// The lowest bits of `x`, put where `mask` has ones, from the lowest up. A step for each of those here; one
/// instruction in the AVX2 and AVX-512 versions of a `simd fn`.
#[inline]
pub fn gosling_deposit(x: u64, mask: u64) -> u64 {
    let (mut out, mut left, mut bit) = (0, mask, 1u64);
    while left != 0 {
        if x & bit != 0 {
            out |= left & left.wrapping_neg();
        }
        left &= left - 1;
        bit = bit.wrapping_shl(1);
    }
    out
}

/// The bits of `x` where `mask` has ones, next to each other from the lowest up: the reverse of `gosling_deposit`.
#[inline]
pub fn gosling_extract(x: u64, mask: u64) -> u64 {
    let (mut out, mut left, mut bit) = (0, mask, 1u64);
    while left != 0 {
        if x & left & left.wrapping_neg() != 0 {
            out |= bit;
        }
        left &= left - 1;
        bit = bit.wrapping_shl(1);
    }
    out
}

/// Whether a `simd fn` runs in a version where those two are an instruction, and a fast one. AMD's processors before
/// Zen 3 have the instructions, but take some 18 cycles or many more for each.
#[inline]
pub fn gosling_fast_deposit() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
        static FAST: AtomicI32 = AtomicI32::new(-1);
        #[cold]
        fn detect() -> i32 {
            #[allow(unused_unsafe)]
            let slow = !cfg!(miri) && unsafe {
                let (who, about) = (core::arch::x86_64::__cpuid(0), core::arch::x86_64::__cpuid(1).eax);
                let family = ((about >> 8) & 15) + ((about >> 20) & 255);
                // AuthenticAMD and HygonGenuine.
                (who.ebx == 0x6874_7541 || who.ebx == 0x6f67_7948) && family < 0x19
            };
            let fast = (simd_level() > 0 && !slow) as i32;
            FAST.store(fast, Relaxed);
            fast
        }
        return match FAST.load(Relaxed) {
            -1 => detect(),
            f => f,
        } == 1;
    }
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// A Rust type with a Goose twin, and how to go between them.
///
/// # Safety
/// `put` must write SIZE bytes that Goose accepts as the twin. If PLAIN, the two must have the same
/// bytes, so that a slice of one can be used as a slice of the other.
pub unsafe trait Value: Copy {
    const SIZE: usize;
    const PLAIN: bool;
    /// # Safety
    /// `p` must point to a valid value of the Goose type, at any alignment.
    unsafe fn get(p: *const u8) -> Self {
        unsafe { (p as *const Self).read_unaligned() }
    }
    /// # Safety
    /// `p` must have SIZE writable, zeroed bytes.
    unsafe fn put(self, p: *mut u8) {
        unsafe { (p as *mut Self).write_unaligned(self) }
    }
}
macro_rules! plain { ($($t:ty)*) => { $(unsafe impl Value for $t {
    const SIZE: usize = size_of::<$t>();
    const PLAIN: bool = true;
})* } }
plain!(i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 bool);

unsafe impl<T: Value, const N: usize> Value for [T; N] {
    const SIZE: usize = N * T::SIZE;
    const PLAIN: bool = T::PLAIN;
    unsafe fn get(p: *const u8) -> Self {
        core::array::from_fn(|i| unsafe { T::get(p.add(i * T::SIZE)) })
    }
    unsafe fn put(self, p: *mut u8) {
        for (i, x) in self.into_iter().enumerate() {
            unsafe { x.put(p.add(i * T::SIZE)) }
        }
    }
}

/// # Safety
/// `R` must be the C form of `T`'s Goose twin.
#[inline]
pub unsafe fn to_raw<T: Value, R>(v: T) -> R {
    const { assert!(T::SIZE == size_of::<R>()) }
    let mut r = MaybeUninit::<R>::zeroed();
    unsafe {
        v.put(r.as_mut_ptr() as *mut u8);
        r.assume_init()
    }
}
/// # Safety
/// As `to_raw`.
#[inline]
pub unsafe fn from_raw<T: Value, R>(r: R) -> T {
    const { assert!(T::SIZE == size_of::<R>()) }
    unsafe { T::get(&raw const r as *const u8) }
}

fn encode<T: Value>(s: &[T]) -> Vec<u8> {
    let mut b = vec![0u8; s.len() * T::SIZE];
    for (i, x) in s.iter().enumerate() {
        unsafe { x.put(b.as_mut_ptr().add(i * T::SIZE)) }
    }
    b
}

/// A slice on its way into Goose: itself if the elements are plain, else converted.
pub struct In<'a, T>(&'a [T], Vec<u8>);
impl<'a, T: Value> In<'a, T> {
    #[inline]
    pub fn new(s: &'a [T]) -> Self {
        In(s, if T::PLAIN { Vec::new() } else { encode(s) })
    }
    #[inline]
    pub fn ptr(&self) -> *const u8 {
        if T::PLAIN { self.0.as_ptr() as *const u8 } else { self.1.as_ptr() }
    }
}

/// The same for a slice Goose may write, whose converted elements then have to come back.
pub struct InOut<'a, T>(&'a mut [T], Vec<u8>);
impl<'a, T: Value> InOut<'a, T> {
    #[inline]
    pub fn new(s: &'a mut [T]) -> Self {
        let b = if T::PLAIN { Vec::new() } else { encode(s) };
        InOut(s, b)
    }
    #[inline]
    pub fn ptr(&mut self) -> *mut u8 {
        if T::PLAIN { self.0.as_mut_ptr() as *mut u8 } else { self.1.as_mut_ptr() }
    }
    /// # Safety
    /// The buffer must hold what Goose left in it.
    #[inline]
    pub unsafe fn back(self) {
        if !T::PLAIN {
            for (i, x) in self.0.iter_mut().enumerate() {
                *x = unsafe { T::get(self.1.as_ptr().add(i * T::SIZE)) };
            }
        }
    }
}

/// Takes an array result while it is still on Goose's stack.
pub type Sink = (*mut c_void, unsafe fn(*mut c_void, *const u8, i64));

/// # Safety
/// `out` is a `Vec<T>`, and `p` has `n` of T's Goose twin.
pub unsafe fn fill<T: Value>(out: *mut c_void, p: *const u8, n: i64) {
    unsafe { *(out as *mut Vec<T>) = take(p, n) }
}
/// # Safety
/// As `fill`, but `out` is an `Option<Vec<T>>`.
pub unsafe fn fill_some<T: Value>(out: *mut c_void, p: *const u8, n: i64) {
    unsafe { *(out as *mut Option<Vec<T>>) = Some(take(p, n)) }
}
/// # Safety
/// `out` is an `Option<T>`, and `p` has one of T's Goose twin.
pub unsafe fn fill_one<T: Value>(out: *mut c_void, p: *const u8, _: i64) {
    unsafe { *(out as *mut Option<T>) = Some(T::get(p)) }
}
/// # Safety
/// `p` has `n` of T's Goose twin.
pub(crate) unsafe fn take<T: Value>(p: *const u8, n: i64) -> Vec<T> {
    let n = n as usize;
    let mut v = Vec::<T>::with_capacity(n);
    unsafe {
        if T::PLAIN {
            if n != 0 {
                core::ptr::copy_nonoverlapping(p, v.as_mut_ptr() as *mut u8, n * T::SIZE);
            }
            v.set_len(n);
        } else {
            v.extend((0..n).map(|i| T::get(p.add(i * T::SIZE))));
        }
    }
    v
}
/// # Safety
/// Never called: what a block's sink is before the first call that needs one.
pub unsafe fn no_sink(_: *mut c_void, _: *const u8, _: i64) {}

/// As far apart as Goose keeps what threads write: two lines on x86-64, one on a Mac.
const LINE: usize = 128;

/// Zeroed memory on a cache line of its own. How much there is stands in the line before it.
pub fn aligned_calloc(n: usize) -> *mut u8 {
    let size = n.next_multiple_of(LINE) + LINE;
    let Ok(layout) = std::alloc::Layout::from_size_align(size, LINE) else { std::process::abort() };
    unsafe {
        let p = std::alloc::alloc_zeroed(layout);
        if p.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        p.cast::<usize>().write(size);
        p.add(LINE)
    }
}

/// # Safety
/// `p` is null or from `aligned_calloc`, and not freed yet.
pub unsafe fn aligned_free(p: *mut u8) {
    if !p.is_null() {
        unsafe {
            let p = p.sub(LINE);
            std::alloc::dealloc(p, std::alloc::Layout::from_size_align_unchecked(p.cast::<usize>().read(), LINE));
        }
    }
}

/// `d` as an integer, or `i64::MIN` if there is none in range, which is what the CPU makes of it.
#[inline(always)]
pub fn truncate(d: f64) -> i64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use core::arch::x86_64::{_mm_cvttsd_si64, _mm_set_sd};
        _mm_cvttsd_si64(_mm_set_sd(d))
    }
    #[cfg(not(target_arch = "x86_64"))]
    if (-9223372036854775808.0..9223372036854775808.0).contains(&d) { d as i64 } else { i64::MIN }
}

/// `x` modulo `D`, rounding down as Goose's `%` does. `D` is above 2 and not a power of two.
///
/// For a negative `x`, floor(x / D) is !(!x / D). So with the sign flipped away both cases divide a
/// number of 63 bits, for which there is always a 64-bit multiplier, and nothing is left to correct.
#[inline(always)]
pub fn floor_rem<const D: i64>(x: i64) -> i64 {
    let (multiplier, shift) = const {
        assert!(D > 2 && D & (D - 1) != 0);
        let bits = 64 - D.leading_zeros();
        (((1u128 << (63 + bits)) / D as u128 + 1) as u64, bits - 1)
    };
    let sign = x >> 63;
    let q = ((((x ^ sign) as u64 as u128 * multiplier as u128) >> 64) as u64 >> shift) as i64 ^ sign;
    x.wrapping_sub(q.wrapping_mul(D))
}

/// A number wherever it is. Goose packs its data.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct Packed<T: Copy>(T);

/// The numbers a matrix may be of, and four at a time.
///
/// # Safety
/// The pointers are good for as many numbers as each says.
pub unsafe trait Number: Copy + Default + core::ops::Add<Output = Self> + core::ops::Mul<Output = Self> {
    type Four: Copy;
    fn four(self) -> Self::Four;
    /// `a + b * c`, rounded twice.
    fn add_product(a: Self::Four, b: Self::Four, c: Self::Four) -> Self::Four;
    /// The four from `p` on.
    unsafe fn load(p: *const Packed<Self>) -> Self::Four;
    /// The three from `p` on, and any fourth. The one before `p` may be read.
    unsafe fn load_three(p: *const Packed<Self>) -> Self::Four;
    /// The two from `p` on, and any others.
    unsafe fn load_two(p: *const Packed<Self>) -> Self::Four;
    /// The first `n`, from 2 to 4.
    unsafe fn store(v: Self::Four, p: *mut Packed<Self>, n: usize);
}

#[cfg(target_arch = "x86_64")]
mod lanes {
    use super::{Number, Packed};
    use core::arch::x86_64::*;

    unsafe impl Number for f32 {
        type Four = __m128;
        #[inline(always)]
        fn four(self) -> __m128 {
            unsafe { _mm_set1_ps(self) }
        }
        #[inline(always)]
        fn add_product(a: __m128, b: __m128, c: __m128) -> __m128 {
            unsafe { _mm_add_ps(a, _mm_mul_ps(b, c)) }
        }
        #[inline(always)]
        unsafe fn load(p: *const Packed<f32>) -> __m128 {
            unsafe { _mm_loadu_ps(p.cast()) }
        }
        #[inline(always)]
        unsafe fn load_three(p: *const Packed<f32>) -> __m128 {
            unsafe {
                let v = _mm_loadu_ps(p.sub(1).cast());
                _mm_shuffle_ps::<0b11_11_10_01>(v, v)
            }
        }
        #[inline(always)]
        unsafe fn load_two(p: *const Packed<f32>) -> __m128 {
            unsafe { _mm_castpd_ps(_mm_set_sd(p.cast::<f64>().read_unaligned())) }
        }
        #[inline(always)]
        unsafe fn store(v: __m128, p: *mut Packed<f32>, n: usize) {
            unsafe {
                if n == 4 {
                    return _mm_storeu_ps(p.cast(), v);
                }
                // The intrinsics for less than a register take aligned pointers.
                p.cast::<f64>().write_unaligned(_mm_cvtsd_f64(_mm_castps_pd(v)));
                if n == 3 {
                    p.add(2).cast::<f32>().write_unaligned(_mm_cvtss_f32(_mm_movehl_ps(v, v)));
                }
            }
        }
    }

    unsafe impl Number for f64 {
        type Four = [__m128d; 2];
        #[inline(always)]
        fn four(self) -> [__m128d; 2] {
            unsafe { [_mm_set1_pd(self); 2] }
        }
        #[inline(always)]
        fn add_product(a: [__m128d; 2], b: [__m128d; 2], c: [__m128d; 2]) -> [__m128d; 2] {
            unsafe { [_mm_add_pd(a[0], _mm_mul_pd(b[0], c[0])), _mm_add_pd(a[1], _mm_mul_pd(b[1], c[1]))] }
        }
        #[inline(always)]
        unsafe fn load(p: *const Packed<f64>) -> [__m128d; 2] {
            unsafe { [_mm_loadu_pd(p.cast()), _mm_loadu_pd(p.add(2).cast())] }
        }
        #[inline(always)]
        unsafe fn load_three(p: *const Packed<f64>) -> [__m128d; 2] {
            unsafe { [_mm_loadu_pd(p.cast()), _mm_set_sd(p.add(2).cast::<f64>().read_unaligned())] }
        }
        #[inline(always)]
        unsafe fn load_two(p: *const Packed<f64>) -> [__m128d; 2] {
            unsafe { [_mm_loadu_pd(p.cast()), _mm_setzero_pd()] }
        }
        #[inline(always)]
        unsafe fn store(v: [__m128d; 2], p: *mut Packed<f64>, n: usize) {
            unsafe {
                _mm_storeu_pd(p.cast(), v[0]);
                match n {
                    4 => _mm_storeu_pd(p.add(2).cast(), v[1]),
                    3 => p.add(2).cast::<f64>().write_unaligned(_mm_cvtsd_f64(v[1])),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
macro_rules! lanes {
    ($($t:ty)*) => {$(
        unsafe impl Number for $t {
            type Four = [$t; 4];
            #[inline(always)]
            fn four(self) -> [$t; 4] {
                [self; 4]
            }
            #[inline(always)]
            fn add_product(a: [$t; 4], b: [$t; 4], c: [$t; 4]) -> [$t; 4] {
                [a[0] + b[0] * c[0], a[1] + b[1] * c[1], a[2] + b[2] * c[2], a[3] + b[3] * c[3]]
            }
            #[inline(always)]
            unsafe fn load(p: *const Packed<$t>) -> [$t; 4] {
                unsafe { [(*p).0, (*p.add(1)).0, (*p.add(2)).0, (*p.add(3)).0] }
            }
            #[inline(always)]
            unsafe fn load_three(p: *const Packed<$t>) -> [$t; 4] {
                unsafe { [(*p).0, (*p.add(1)).0, (*p.add(2)).0, (*p.add(2)).0] }
            }
            #[inline(always)]
            unsafe fn load_two(p: *const Packed<$t>) -> [$t; 4] {
                unsafe { [(*p).0, (*p.add(1)).0, (*p.add(1)).0, (*p.add(1)).0] }
            }
            #[inline(always)]
            unsafe fn store(v: [$t; 4], p: *mut Packed<$t>, n: usize) {
                (0..n).for_each(|i| unsafe { *p.add(i) = Packed(v[i]) });
            }
        }
    )*};
}
#[cfg(not(target_arch = "x86_64"))]
lanes!(f32 f64);

/// The product of two small matrices in flat arrays: for each of the `ROWS` rows of the result, and
/// each of the `LANES` numbers that lie together in one, the sum over `STEPS` of a number of `one`
/// times a number of `many`. Row `r` and step `s` are at `ONE + r * ONE_ROW + s * ONE_STEP`,
/// `MANY + s * MANY_STEP` and `OUT + r * OUT_ROW`. `INNER`: the loop over a row was the inner one.
///
/// # Safety
/// The pointers are good for reads, and `w` for writes.
#[inline(always)]
pub unsafe fn matrix_product<
    T: Number,
    const A: usize,
    const B: usize,
    const W: usize,
    const ROWS: usize,
    const LANES: usize,
    const STEPS: usize,
    const ONE: usize,
    const ONE_ROW: usize,
    const ONE_STEP: usize,
    const MANY: usize,
    const MANY_STEP: usize,
    const OUT: usize,
    const OUT_ROW: usize,
    const INNER: bool,
>(
    one: *const [T; A],
    many: *const [T; B],
    w: *mut [T; W],
) {
    const {
        // Every place is in its array, and the rows of the result are apart from each other.
        assert!(ROWS > 1 && STEPS > 1 && LANES > 1 && LANES <= 4 && MANY_STEP > 0 && OUT_ROW >= LANES);
        assert!(ONE + (ROWS - 1) * ONE_ROW + (STEPS - 1) * ONE_STEP < A);
        assert!(MANY + (STEPS - 1) * MANY_STEP + LANES <= B && OUT + (ROWS - 1) * OUT_ROW + LANES <= W);
    }
    let apart = |p: usize, n: usize| {
        let (w, size) = (w as usize, size_of::<[T; W]>());
        w.wrapping_sub(p) >= n && p.wrapping_sub(w) >= size
    };
    let (one, many, w) = (one as *const Packed<T>, many as *const Packed<T>, w as *mut Packed<T>);

    /// The loops as they were written, for a result that overlaps what it is made of.
    #[cold]
    #[inline(never)]
    unsafe fn in_order<
        T: Number,
        const ROWS: usize,
        const LANES: usize,
        const STEPS: usize,
        const ONE: usize,
        const ONE_ROW: usize,
        const ONE_STEP: usize,
        const MANY: usize,
        const MANY_STEP: usize,
        const OUT: usize,
        const OUT_ROW: usize,
        const INNER: bool,
    >(
        one: *const Packed<T>,
        many: *const Packed<T>,
        w: *mut Packed<T>,
    ) {
        let (n, m) = if INNER { (ROWS, LANES) } else { (LANES, ROWS) };
        for i in 0..n {
            for j in 0..m {
                let (r, l) = if INNER { (i, j) } else { (j, i) };
                let mut sum = T::default();
                unsafe {
                    for s in 0..STEPS {
                        sum = sum + (*one.add(ONE + r * ONE_ROW + s * ONE_STEP)).0 * (*many.add(MANY + l + s * MANY_STEP)).0;
                    }
                    *w.add(OUT + r * OUT_ROW + l) = Packed(sum);
                }
            }
        }
    }
    if !(apart(one as usize, size_of::<[T; A]>()) && apart(many as usize, size_of::<[T; B]>())) {
        return unsafe {
            in_order::<T, ROWS, LANES, STEPS, ONE, ONE_ROW, ONE_STEP, MANY, MANY_STEP, OUT, OUT_ROW, INNER>(one, many, w)
        };
    }
    let mut lines = [T::default().four(); STEPS];
    let mut s = 0;
    while s < STEPS {
        let at = MANY + s * MANY_STEP;
        lines[s] = unsafe {
            let p = many.add(at);
            match LANES {
                2 => T::load_two(p),
                // A row of three takes the number after it along, for nothing.
                3 if at + 4 > B => T::load_three(p),
                _ => T::load(p),
            }
        };
        s += 1;
    }
    let mut r = 0;
    while r < ROWS {
        let mut sum = T::default().four();
        let mut s = 0;
        while s < STEPS {
            let x = unsafe { (*one.add(ONE + r * ONE_ROW + s * ONE_STEP)).0 };
            sum = T::add_product(sum, x.four(), lines[s]);
            s += 1;
        }
        // Four where the fourth is the next row's first, still to come.
        let n = if LANES == 3 && OUT_ROW == 3 && r + 1 < ROWS { 4 } else { LANES };
        unsafe { T::store(sum, w.add(OUT + r * OUT_ROW), n) };
        r += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{floor_rem, matrix_product, truncate};

    #[test]
    fn truncates() {
        for (d, v) in [(0.0, 0), (-0.0, 0), (1.9, 1), (-1.9, -1), (9223372036854774784.0, 9223372036854774784),
            (-9223372036854775808.0, i64::MIN), (9223372036854775808.0, i64::MIN), (-9223372036854777856.0, i64::MIN),
            (f64::INFINITY, i64::MIN), (f64::NEG_INFINITY, i64::MIN), (f64::NAN, i64::MIN), (1e300, i64::MIN)]
        {
            assert_eq!(truncate(d), v, "{d}");
        }
    }

    /// Against the loops, with the result apart from its factors and on top of them.
    #[test]
    fn matrix_products() {
        macro_rules! check {
            ($t:ty, $n:literal, $rows:literal $lanes:literal $steps:literal, $o:literal $or:literal $os:literal, $m:literal $ms:literal, $w:literal $wr:literal, $inner:literal) => {{
                const N: usize = $n;
                // Three arrays of N in one, at every distance and at odd addresses.
                for (a, b, w) in (0..=2 * N).flat_map(|a| [(a, N, 2 * N), (N, a, 0), (0, 2 * N, a), (a, a, N)]) {
                    let numbers: Vec<$t> = (0..3 * N).map(|i| ((i * 37 + 11) % 101) as $t * 0.37 - 15.1).collect();
                    let mut want = numbers.clone();
                    let (n, k) = if $inner { ($rows, $lanes) } else { ($lanes, $rows) };
                    for i in 0..n {
                        for j in 0..k {
                            let (r, l) = if $inner { (i, j) } else { (j, i) };
                            let mut sum: $t = 0.0;
                            for s in 0..$steps {
                                sum = sum + want[a + $o + r * $or + s * $os] * want[b + $m + l + s * $ms];
                            }
                            want[w + $w + r * $wr + l] = sum;
                        }
                    }
                    const S: usize = size_of::<$t>();
                    let mut bytes = vec![0u8; 3 * N * S + 1];
                    numbers.iter().enumerate().for_each(|(i, v)| bytes[1 + i * S..1 + (i + 1) * S].copy_from_slice(&v.to_ne_bytes()));
                    let p = unsafe { bytes.as_mut_ptr().add(1) };
                    let at = |i: usize| unsafe { p.add(i * S) } as *mut [$t; N];
                    unsafe { matrix_product::<$t, N, N, N, $rows, $lanes, $steps, $o, $or, $os, $m, $ms, $w, $wr, $inner>(at(a), at(b), at(w)) };
                    let got: Vec<$t> = bytes[1..].chunks(S).map(|c| <$t>::from_ne_bytes(c.try_into().unwrap())).collect();
                    // Which NaN is up to the CPU, and to Miri's dice.
                    let bits = |v: &[$t]| v.iter().map(|v| if cfg!(miri) && v.is_nan() { 0 } else { v.to_bits() }).collect::<Vec<_>>();
                    assert_eq!(bits(&got), bits(&want), "{a} {b} {w}");
                }
            }};
        }
        macro_rules! both {
            ($($x:tt)*) => { check!(f32, $($x)*); check!(f64, $($x)*); };
        }
        both!(4, 2 2 2, 0 2 1, 0 2, 0 2, true);
        both!(9, 3 3 3, 0 3 1, 0 3, 0 3, true);
        both!(9, 3 3 3, 0 3 1, 0 3, 0 3, false);
        both!(16, 4 4 4, 0 4 1, 0 4, 0 4, true);
        both!(16, 4 4 4, 0 4 1, 0 4, 0 4, false);
        both!(12, 3 4 3, 0 4 1, 0 4, 0 4, true);
        both!(12, 2 3 4, 1 4 1, 0 3, 2 4, true);
        both!(16, 3 3 3, 0 4 1, 0 4, 0 4, false);
        both!(9, 3 3 2, 0 1 3, 3 3, 0 3, true);
    }

    #[test]
    fn floor_rem_rounds_down() {
        macro_rules! check {
            ($($d:literal)*) => {$({
                const D: i64 = $d;
                let ok = |x: i64| assert_eq!(floor_rem::<D>(x), x.rem_euclid(D), "{x} % {D}");
                let mut r = 88172645463325252u64;
                for i in 0..if cfg!(miri) { 200 } else { 100_000 } {
                    r ^= r << 13;
                    r ^= r >> 7;
                    r ^= r << 17;
                    let x = r as i64 >> (i % 64);
                    ok(x);
                    let multiple = x / D * D;
                    ok(multiple);
                    ok(multiple.saturating_sub(1));
                    ok(multiple.saturating_add(1));
                }
                for i in 0..if cfg!(miri) { 100 } else { 3000 } {
                    [i, -i, i64::MIN + i, i64::MAX - i].into_iter().for_each(ok);
                }
            })*};
        }
        check!(3 5 6 7 9 10 11 12 13 25 60 97 100 125 641 1000 1003 3600 10007 65535 65537 86400 100003 1000000
            1000003 998244353 1000000007 4294967295 4294967297 1099511627777 4611686018427387903
            4611686018427387905 9223372036854775806 9223372036854775807);
    }
}
