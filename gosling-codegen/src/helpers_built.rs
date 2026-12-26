pub unsafe fn gs_uleb_read(mut p: *const uint8_t) -> int64_t {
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
}

pub unsafe fn gs_uleb_write(mut p: *mut uint8_t, mut v: uint64_t) -> int64_t {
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
}

pub unsafe fn gs_memcpy(mut dst: *mut c_void, mut src: *const c_void, mut n: usize) {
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
}
