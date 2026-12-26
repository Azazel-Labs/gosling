//! Goose's variable-length integers and its small copies, without branches on how long one is, and
//! its conversion of a float to an integer. Not how far a number reaches: what comes next waits for
//! that, unless there is a branch for the CPU to guess.
//!
//! That is up to the data, so in a tree, a record or a text the CPU guesses wrong all the time. Up to
//! two bytes of an integer, and from 4 to 16 of a copy, these work it out instead. They touch the
//! value's own bytes only, as Goose's do: a neighbour may be live, or past the end.

use syn::{parse_quote, Block};

pub(crate) fn body(name: &str) -> Option<Block> {
    Some(match name {
        "gs_uleb_read" => parse_quote!({
            let b = *p;
            let more = (b >> 7) as usize;
            // The first byte again if it is the only one.
            let c = *p.add(more);
            let mut v = (b & 0x7f) as uint64_t | ((c as uint64_t & (more as uint64_t).wrapping_neg()) & 0x7f) << 7;
            if c & 0x80 != 0 {
                let mut i = 2;
                loop {
                    let b = *p.add(i);
                    v |= ((b & 0x7f) as uint64_t).wrapping_shl(7 * i as u32);
                    if b & 0x80 == 0 { break; }
                    i += 1;
                }
            }
            v as int64_t
        }),
        "gs_uleb_write" => parse_quote!({
            let two = v > 0x7f;
            if v < 1 << 14 {
                let b = v as uint8_t & 0x7f | (two as uint8_t) << 7;
                *p = b;
                // The same byte again if it is the only one.
                *p.add(two as usize) = if two { (v >> 7) as uint8_t } else { b };
                return two as int64_t + 1;
            }
            let mut n = 0;
            while v > 0x7f {
                *p.add(n) = v as uint8_t | 0x80;
                v >>= 7;
                n += 1;
            }
            *p.add(n) = v as uint8_t;
            n as int64_t + 1
        }),
        // One test for all that is out of range, and none on the way there.
        "gs_f2iwrap" => parse_quote!({
            let v = __rt::truncate(d);
            if v != int64_t::MIN { v } else { gs_f2iwrap_slow(d) }
        }),
        // C has no one name for these that every system knows.
        "gs_aligned_calloc" => parse_quote!({ __rt::aligned_calloc(n as usize) as *mut ::core::ffi::c_void }),
        "gs_aligned_free" => parse_quote!({ __rt::aligned_free(p as *mut u8) }),
        // One rounding where the baseline has the instruction for it, as Goose has it.
        "gs_mul_add_separate" | "gs_mul_addf_separate" => parse_quote!({
            if cfg!(target_arch = "aarch64") { x.mul_add(y, z) } else { x * y + z }
        }),
        "gs_memcpy" => parse_quote!({
            // Not as numbers: there may be pointers among them.
    use ::core::{mem::MaybeUninit as Bytes, ptr::{read_unaligned as rd, write_unaligned as wr}};
            let (d, s, n) = (dst as *mut u8, src as *const u8, n as usize);
            if n <= 16 {
                if n >= 4 {
                    // Four moves of 4 that overlap as much as they have to.
                    let (off, end) = ((n >> 3) * 4, n - 4);
                    let a = rd(s as *const Bytes<u32>);
                    let b = rd(s.add(off) as *const Bytes<u32>);
                    let c = rd(s.add(end - off) as *const Bytes<u32>);
                    let e = rd(s.add(end) as *const Bytes<u32>);
                    wr(d as *mut Bytes<u32>, a);
                    wr(d.add(off) as *mut Bytes<u32>, b);
                    wr(d.add(end - off) as *mut Bytes<u32>, c);
                    wr(d.add(end) as *mut Bytes<u32>, e);
                } else if n != 0 {
                    let (a, b, c) = (rd(s as *const Bytes<u8>), rd(s.add(n >> 1) as *const Bytes<u8>), rd(s.add(n - 1) as *const Bytes<u8>));
                    wr(d as *mut Bytes<u8>, a);
                    wr(d.add(n >> 1) as *mut Bytes<u8>, b);
                    wr(d.add(n - 1) as *mut Bytes<u8>, c);
                }
                return;
            }
            if n <= 256 {
                let mut i = 0;
                while i + 16 < n {
                    wr(d.add(i) as *mut Bytes<u128>, rd(s.add(i) as *const Bytes<u128>));
                    i += 16;
                }
                wr(d.add(n - 16) as *mut Bytes<u128>, rd(s.add(n - 16) as *const Bytes<u128>));
                return;
            }
            memcpy(dst, src, n as _);
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(non_camel_case_types, non_snake_case, unused_mut)]
    use core::ffi::c_void;
    type uint8_t = u8;
    type uint64_t = u64;
    type int64_t = i64;

    /// The bodies above as functions; `tests::same_text` holds them to be the same.
    mod built {
        use super::*;
        unsafe extern "C" {
            fn memcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void;
        }
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/helpers_built.rs"));
    }
    use built::*;

    #[test]
    fn same_text() {
        let file: syn::File = syn::parse_str(include_str!("helpers_built.rs")).unwrap();
        for item in file.items {
            let syn::Item::Fn(f) = item else { panic!() };
            assert_eq!(super::body(&f.sig.ident.to_string()).unwrap(), *f.block, "{}", f.sig.ident);
        }
    }

    /// The straightforward way.
    fn plain(mut v: u64) -> Vec<u8> {
        let mut out = vec![];
        while v > 0x7f {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
        out
    }

    #[test]
    fn integers() {
        let edges = (0..64).flat_map(|b| [(1u64 << b) - 1, 1 << b, (1 << b) + 1]).chain([u64::MAX]);
        for v in (0..70_000).chain(edges) {
            let want = plain(v);
            let mut buf = [0xee_u8; 16];
            unsafe {
                assert_eq!(gs_uleb_write(buf.as_mut_ptr().add(2), v), want.len() as i64);
                assert_eq!(&buf[2..2 + want.len()], &want[..], "{v}");
                assert!(buf[..2].iter().chain(&buf[2 + want.len()..]).all(|b| *b == 0xee), "{v}");
                // Boxed, so that a read past the end is one a memory checker sees.
                let exact = want.into_boxed_slice();
                assert_eq!(gs_uleb_read(exact.as_ptr()) as u64, v);
            }
        }
    }

    #[test]
    fn copies() {
        for n in 0..400 {
            let from: Box<[u8]> = (0..n).map(|i| (i * 7 + 1) as u8).collect();
            let mut to = vec![0xee_u8; n + 40];
            unsafe { gs_memcpy(to.as_mut_ptr().add(20) as _, from.as_ptr() as _, n) };
            assert_eq!(&to[20..20 + n], &from[..]);
            assert!(to[..20].iter().chain(&to[20 + n..]).all(|b| *b == 0xee), "{n}");
        }
    }
}
