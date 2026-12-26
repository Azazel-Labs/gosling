//! Results that stay where Goose left them.

use super::__rt::{Regions, Value};
use core::ffi::c_void;
use core::fmt;
use core::marker::PhantomData;
use core::ops::Range;
use std::borrow::Cow;

/// An array that a method of a Goose object returned, read where Goose has it.
///
/// It borrows the object, so no other call can change it meanwhile: take what you need out of it, or
/// all of it with [`to_vec`](View::to_vec), before the next one. Goose packs its data without regard
/// for alignment, so elements come out by value, which costs nothing. A `View` of bytes is a `&[u8]`
/// too, and [`to_slice`](View::to_slice) gives a slice of anything.
///
/// ```
/// gosling::goose! {
///     struct List;
///     var all: i64[>..] = [];
///     export fn push(x: i64) -> const i64[:] { all.push(x); all }
/// }
/// let mut list = List::new();
/// list.push(1);
/// let v = list.push(2);
/// assert_eq!(v.iter().sum::<i64>(), 3);
/// ```
/// What Goose may have changed or moved cannot be looked at:
/// ```compile_fail,E0499
/// gosling::goose! {
///     struct List;
///     var all: i64[>..] = [];
///     export fn push(x: i64) -> const i64[:] { all.push(x); all }
/// }
/// let mut list = List::new();
/// let before = list.push(1);
/// list.push(2);
/// println!("{before:?}");
/// ```
pub struct View<'a, T> {
    // `len` values of the Goose twin of T, any of which may be read for as long as `self` exists.
    data: *const u8,
    len: usize,
    /// Keeps `data`, where Goose does not.
    _own: Vec<u8>,
    _of: PhantomData<&'a [T]>,
}
// It is no more than a `&[T]` or a `Vec<T>`.
unsafe impl<T: Sync> Send for View<'_, T> {}
unsafe impl<T: Sync> Sync for View<'_, T> {}

impl<'a, T: Value> View<'a, T> {
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[inline]
    pub fn get(&self, i: usize) -> Option<T> {
        // The `if` is what makes it one of the `len`.
        if i < self.len { Some(unsafe { T::get(self.data.add(i * T::SIZE)) }) } else { None }
    }
    #[inline]
    pub fn iter(&self) -> Iter<'_, T> {
        Iter { view: self, left: 0..self.len }
    }
    pub fn to_vec(&self) -> Vec<T> {
        unsafe { super::__rt::take(self.data, self.len as i64) }
    }
    /// The elements as a slice: itself if they happen to be aligned as Rust wants them, or a copy.
    #[inline]
    pub fn to_slice(&self) -> Cow<'_, [T]> {
        if T::PLAIN && self.data.cast::<T>().is_aligned() {
            // PLAIN is that the bytes are the same. The memory is not written to while `self` exists.
            Cow::Borrowed(unsafe { core::slice::from_raw_parts(self.data.cast(), self.len) })
        } else {
            Cow::Owned(self.to_vec())
        }
    }

    /// # Safety
    /// `data` has `len` of T's Goose twin. Where that is `memory`'s, it stays, unchanged, for `'a`.
    #[doc(hidden)]
    #[inline]
    pub unsafe fn new(data: *const u8, len: i64, memory: Memory) -> Self {
        let n = len as usize * T::SIZE;
        if n == 0 {
            // For `to_slice`, any aligned address will do.
            return View { data: core::ptr::NonNull::<T>::dangling().as_ptr().cast(), len: len as usize, _own: Vec::new(), _of: PhantomData };
        }
        if unsafe { memory.has(data, n) } {
            return View { data, len: len as usize, _own: Vec::new(), _of: PhantomData };
        }
        // An argument's, a constant's, or a local's.
        let own = unsafe { core::slice::from_raw_parts(data, n) }.to_vec();
        View { data: own.as_ptr(), len: len as usize, _own: own, _of: PhantomData }
    }
}

/// What an object owns: its data stacks and, from `.1` to `.2`, its globals.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Memory(pub *const Regions, pub *const u8, pub *const u8);
impl Memory {
    #[inline]
    unsafe fn has(self, p: *const u8, n: usize) -> bool {
        let (p, end) = (p as usize, p as usize + n);
        (self.1 as usize <= p && end <= self.2 as usize) || unsafe { (*self.0).have(p, end) }
    }
}

/// Where a sink puts a view.
#[doc(hidden)]
pub struct Place<'a, T>(pub Memory, pub Option<View<'a, T>>);
/// # Safety
/// `out` is a `Place<T>`, and the rest as for `View::new`.
#[doc(hidden)]
pub unsafe fn fill_view<T: Value>(out: *mut c_void, p: *const u8, n: i64) {
    unsafe {
        let place = &mut *(out as *mut Place<T>);
        place.1 = Some(View::new(p, n, place.0));
    }
}

/// See [`View::iter`].
pub struct Iter<'v, T> {
    view: &'v View<'v, T>,
    left: Range<usize>,
}
/// Of a [`View`] by value.
pub struct IntoIter<'a, T> {
    view: View<'a, T>,
    left: Range<usize>,
}
macro_rules! iterator { ($($t:ident)*) => { $(
    impl<T: Value> Iterator for $t<'_, T> {
        type Item = T;
        #[inline]
        fn next(&mut self) -> Option<T> {
            let i = self.left.next()?;
            // `left` starts as all there are.
            Some(unsafe { T::get(self.view.data.add(i * T::SIZE)) })
        }
        #[inline]
        fn size_hint(&self) -> (usize, Option<usize>) {
            self.left.size_hint()
        }
        #[inline]
        fn nth(&mut self, n: usize) -> Option<T> {
            self.view.get(self.left.nth(n)?)
        }
    }
    impl<T: Value> DoubleEndedIterator for $t<'_, T> {
        #[inline]
        fn next_back(&mut self) -> Option<T> {
            self.view.get(self.left.next_back()?)
        }
    }
    impl<T: Value> ExactSizeIterator for $t<'_, T> {}
    impl<T: Value> core::iter::FusedIterator for $t<'_, T> {}
)* } }
iterator!(Iter IntoIter);
impl<'a, T: Value> IntoIterator for View<'a, T> {
    type Item = T;
    type IntoIter = IntoIter<'a, T>;
    #[inline]
    fn into_iter(self) -> IntoIter<'a, T> {
        IntoIter { left: 0..self.len, view: self }
    }
}
impl<'v, T: Value> IntoIterator for &'v View<'_, T> {
    type Item = T;
    type IntoIter = Iter<'v, T>;
    #[inline]
    fn into_iter(self) -> Iter<'v, T> {
        self.iter()
    }
}

impl core::ops::Deref for View<'_, u8> {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.data, self.len) }
    }
}
impl AsRef<[u8]> for View<'_, u8> {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self
    }
}
impl<T: Value + fmt::Debug> fmt::Debug for View<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}
impl<T: Value> From<View<'_, T>> for Vec<T> {
    fn from(v: View<'_, T>) -> Self {
        v.to_vec()
    }
}
impl<T: Value + PartialEq> PartialEq for View<'_, T> {
    fn eq(&self, o: &Self) -> bool {
        self.iter().eq(o.iter())
    }
}
impl<T: Value + PartialEq> PartialEq<[T]> for View<'_, T> {
    fn eq(&self, o: &[T]) -> bool {
        self.len == o.len() && self.iter().zip(o).all(|(a, b)| a == *b)
    }
}
impl<T: Value + PartialEq> PartialEq<&[T]> for View<'_, T> {
    fn eq(&self, o: &&[T]) -> bool {
        *self == **o
    }
}
impl<T: Value + PartialEq> PartialEq<Vec<T>> for View<'_, T> {
    fn eq(&self, o: &Vec<T>) -> bool {
        *self == **o
    }
}
impl<T: Value + PartialEq, const N: usize> PartialEq<[T; N]> for View<'_, T> {
    fn eq(&self, o: &[T; N]) -> bool {
        *self == o[..]
    }
}
impl<T: Value + PartialEq, const N: usize> PartialEq<&[T; N]> for View<'_, T> {
    fn eq(&self, o: &&[T; N]) -> bool {
        *self == o[..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a, T: Value>(bytes: &'a [u8], n: i64, regions: &'a Regions) -> View<'a, T> {
        let r = bytes.as_ptr_range();
        assert!(n as usize * T::SIZE <= bytes.len());
        unsafe { View::new(bytes.as_ptr(), n, Memory(regions, r.start, r.end)) }
    }

    #[test]
    fn reads_what_is_not_aligned() {
        let regions = Regions::new();
        let mut b = vec![0u8; 1];
        for i in 0..100i64 {
            b.extend((i * 7).to_ne_bytes());
        }
        for at in [0, 1] {
            let v = view::<i64>(&b[at..], 99, &regions);
            assert_eq!(v.data, b[at..].as_ptr());
            assert_eq!(v.to_vec(), v.iter().collect::<Vec<_>>());
            assert_eq!(v, v.to_slice()[..]);
            assert_eq!(v.iter().rev().len(), 99);
            assert_eq!((v.get(98).is_some(), v.get(99), v.iter().nth(99)), (true, None, None));
        }
        let v = view::<i64>(&b[1..], 100, &regions);
        assert_eq!(v.iter().rev().next(), Some(99 * 7));
        assert_eq!(v.into_iter().sum::<i64>(), 7 * 4950);
    }

    #[test]
    fn keeps_what_is_not_the_objects() {
        let regions = Regions::new();
        let none = core::ptr::null();
        let b = vec![1u8, 2, 3];
        let v = unsafe { View::<u8>::new(b.as_ptr(), 3, Memory(&regions, none, none)) };
        drop(b);
        let v = std::thread::spawn(move || v).join();
        assert_eq!(v.unwrap(), [1, 2, 3]);
        let e = unsafe { View::<i64>::new(none, 0, Memory(&regions, none, none)) };
        assert!(e.is_empty() && e.to_slice().is_empty() && e == []);
    }
}
