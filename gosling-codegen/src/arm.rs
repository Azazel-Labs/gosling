//! Goose's lane operations in ARM64's own instructions.
//!
//! The 128-bit code Goose writes is for SSE2, and `gosling::__rt::neon` has SSE2's intrinsics in
//! NEON. These are the operations SSE2 takes several of them for, or goes lane by lane, and NEON has
//! an instruction or two. Each computes the same bits, but where C leaves the result undefined.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{parse_quote, Block};

/// Another body for `name`, if it has one here.
pub(crate) fn body(name: &str, sig: &syn::Signature) -> Option<Block> {
    let name = name.strip_prefix("gs_x128_")?;
    let p: Vec<_> = sig
        .inputs
        .iter()
        .filter_map(|a| match a {
            syn::FnArg::Typed(t) => match &*t.pat {
                syn::Pat::Ident(i) => Some(i.ident.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let cast = |e: TokenStream| quote!(::core::mem::transmute(#e));
    let e = match (name, &p[..]) {
        ("r128mul_8", [a, b]) => cast(quote!(vmulq_u8(::core::mem::transmute(#a), ::core::mem::transmute(#b)))),
        ("r128mul_32", [a, b]) => cast(quote!(vmulq_u32(::core::mem::transmute(#a), ::core::mem::transmute(#b)))),
        ("r128eq64", [a, b]) => cast(quote!(vceqq_s64(#a, #b))),
        ("r128gt64", [a, b]) => cast(quote!(vcgtq_s64(#a, #b))),
        ("r128floor_f32", [x]) => quote!(vrndmq_f32(#x)),
        ("r128floor_f64", [x]) => quote!(vrndmq_f64(#x)),
        ("r128ceil_f32", [x]) => quote!(vrndpq_f32(#x)),
        ("r128ceil_f64", [x]) => quote!(vrndpq_f64(#x)),
        ("r128trunc_f32", [x]) => quote!(vrndq_f32(#x)),
        ("r128trunc_f64", [x]) => quote!(vrndq_f64(#x)),
        ("r128u32f32", [x]) => quote!(vcvtq_f32_u32(::core::mem::transmute(#x))),
        ("r128i64f64", [x]) => quote!(vcvtq_f64_s64(#x)),
        ("r128u64f64", [x]) => quote!(vcvtq_f64_u64(::core::mem::transmute(#x))),
        _ => return lanes(name, &p, sig),
    };
    Some(parse_quote!({ #e }))
}

fn lanes(name: &str, p: &[syn::Ident], sig: &syn::Signature) -> Option<Block> {
    let mut words = name.split('_');
    let (op, rest) = (words.next()?, words.collect::<Vec<_>>());
    let unit: usize = rest.last()?.parse().ok()?;
    let bits = |t: &str| t[1..].parse::<usize>().ok().filter(|_| matches!(&t[..1], "i" | "u" | "f"));
    // How many registers the lanes of a T fill.
    let regs = |t: &str| Some((bits(t)? / unit).max(1));
    let reg = |x: &syn::Ident, t: &str, k: usize| -> Option<TokenStream> {
        let r = format_ident!("r{k}");
        Some(if regs(t)? == 1 { quote!(#x) } else { quote!(#x.#r) })
    };
    let whole = |r: Vec<TokenStream>| -> Option<Block> {
        let syn::ReturnType::Type(_, ty) = &sig.output else { return None };
        if let [r] = &r[..] {
            return Some(parse_quote!({ ::core::mem::transmute(#r) }));
        }
        let names = (0..r.len()).map(|k| format_ident!("r{k}"));
        Some(parse_quote!({ #ty { #(#names: ::core::mem::transmute(#r),)* } }))
    };
    match (op, &rest[..], p) {
        ("any", _, [m]) => Some(parse_quote!({ (vmaxvq_u32(::core::mem::transmute(#m)) != 0) as _ })),
        ("mbits", _, [m]) => {
            let f = format_ident!("bits{unit}");
            Some(parse_quote!({ #f(::core::mem::transmute(#m)) }))
        }
        ("shl" | "shll" | "shr" | "shrl", [t, _], [a, n]) => {
            let b = bits(t)?;
            let left = op.starts_with("shl");
            let shift = format_ident!("vshlq_{}{b}", if left || t.starts_with('u') { "u" } else { "s" });
            let (and, dup, neg) = (format_ident!("vandq_s{b}"), format_ident!("vdupq_n_s{b}"), format_ident!("vnegq_s{b}"));
            let mask = proc_macro2::Literal::usize_unsuffixed(b - 1);
            whole((0..regs(t)?).map(|k| {
                let (a, n) = (reg(a, t, k)?, reg(n, t, k)?);
                let n = quote!(#and(::core::mem::transmute(#n), #dup(#mask)));
                let n = if left { n } else { quote!(#neg(#n)) };
                Some(quote!(#shift(::core::mem::transmute(#a), #n)))
            }).collect::<Option<_>>()?)
        }
        // LLVM makes one instruction of this if it is all in one type.
        ("sel", [t, _], [m, a, b]) => {
            // All ones, as a signed number, are all ones at any width.
            let masks = resize(vec![quote!(#m)], unit, bits(t)?, unit, true);
            whole(masks.into_iter().enumerate().map(|(k, m)| {
                let (a, b) = (reg(a, t, k)?, reg(b, t, k)?);
                Some(quote!(pick(::core::mem::transmute(#m), ::core::mem::transmute(#a), ::core::mem::transmute(#b))))
            }).collect::<Option<_>>()?)
        }
        ("lt" | "le" | "gt" | "ge" | "eq" | "ne", [t, _], [a, b]) => {
            let width = bits(t)?;
            let kind = if t.starts_with('i') { "s" } else { &t[..1] };
            let f = format_ident!("vc{}q_{kind}{width}", if op == "ne" { "eq" } else { op });
            let parts = (0..regs(t)?).map(|k| {
                let (a, b) = (reg(a, t, k)?, reg(b, t, k)?);
                let m = quote!(#f(::core::mem::transmute(#a), ::core::mem::transmute(#b)));
                Some(if op == "ne" { quote!(vmvnq_u8(::core::mem::transmute(#m))) } else { m })
            });
            // All ones, as a signed number, are all ones at any width.
            whole(resize(parts.collect::<Option<_>>()?, width, unit, unit, true))
        }
        ("conv", [f, t, _], [x]) if !f.starts_with('f') && !t.starts_with('f') => {
            let parts = (0..regs(f)?).map(|k| reg(x, f, k)).collect::<Option<_>>()?;
            whole(resize(parts, bits(f)?, bits(t)?, unit, f.starts_with('i')))
        }
        ("gather", [t, i @ ("i32" | "i64"), "32"], [p, _, i_, m]) if bits(t)? == 32 => {
            let (any, sel, zero) = (format_ident!("gs_x128_any_32"), format_ident!("gs_x128_sel_{i}_32"), format_ident!("gs_x128_zero_{i}_32"));
            let i64s = if *i == "i32" { quote!(let i: [i32; 4]) } else { quote!(let i: [i64; 4]) };
            // Lanes that are off read the first element, which is there if any lane is on.
            Some(parse_quote!({
                if #any(#m) == 0 { return ::core::mem::transmute(vdupq_n_u32(0)); }
                #i64s = ::core::mem::transmute(#sel(#m, #i_, #zero()));
                ::core::mem::transmute(gather32(#p as *const u32, [i[0] as isize, i[1] as isize, i[2] as isize, i[3] as isize]))
            }))
        }
        ("abs" | "neg", [t @ ("f32" | "f64"), _], [a]) => {
            let f = format_ident!("v{op}q_{t}");
            whole((0..regs(t)?).map(|k| reg(a, t, k).map(|a| quote!(#f(#a)))).collect::<Option<_>>()?)
        }
        ("divk", [t @ ("i32" | "u32"), "32" | "64"], [a, d]) => {
            let f = format_ident!("div_{t}");
            Some(parse_quote!({ #f(#a, #d) }))
        }
        ("conv", [f @ ("f32" | "f64"), t @ ("i32" | "u32" | "i64" | "u64"), _], [x]) => whole(from_float(f, t, unit, x)?),
        ("conv", [f @ ("i64" | "u64"), "f32", _], [x]) => {
            // By way of f64 it would be rounded twice.
            let ty = format_ident!("{f}");
            let parts: Vec<_> = (0..regs(f)?).map(|k| reg(x, f, k)).collect::<Option<_>>()?;
            let halves = parts.iter().map(|r| quote!({
                let x: [#ty; 2] = ::core::mem::transmute(#r);
                ::core::mem::transmute([x[0] as f32, x[1] as f32])
            }));
            let halves: Vec<_> = halves.collect();
            match &halves[..] {
                [a] => Some(parse_quote!({ vcombine_f32(#a, vdup_n_f32(0.0)) })),
                [a, b] => Some(parse_quote!({ vcombine_f32(#a, #b) })),
                _ => None,
            }
        }
        ("conv", ["u32", "f64", _], [x]) => {
            let wide = |low| quote!(vcvtq_f64_u64(vmovl_u32(#low(::core::mem::transmute(#x)))));
            let (lo, hi) = (wide(quote!(vget_low_u32)), wide(quote!(vget_high_u32)));
            match unit {
                64 => whole(vec![lo]),
                32 => whole(vec![lo, hi]),
                _ => None,
            }
        }
        ("q2f", ["f64", "32" | "64"], [x]) => {
            whole((0..regs("i64")?).map(|k| reg(x, "i64", k).map(|x| quote!(vcvtq_f64_s64(#x)))).collect::<Option<_>>()?)
        }
        // Goose wraps what is out of range, which is rare: `f2il` does.
        ("f2i", [f @ ("f32" | "f64"), t @ ("i64" | "i32"), "32" | "64"], [x]) => {
            let limit = if *t == "i64" { quote!(9223372036854775808.0) } else { quote!(2147483648.0) };
            let fits = (0..regs(f)?).map(|k| {
                let x = reg(x, f, k)?;
                let (lt, dup) = (format_ident!("vcaltq_{f}"), format_ident!("vdupq_n_{f}"));
                Some(quote!(::core::mem::transmute(#lt(#x, #dup(#limit)))))
            });
            let fits: Vec<TokenStream> = fits.collect::<Option<_>>()?;
            let fits = match &fits[..] {
                // The upper lanes of a register that is half used may hold anything.
                [m] if *f == "f32" && unit == 64 => quote!(vminv_u32(vget_low_u32(#m))),
                [m] => quote!(vminvq_u32(#m)),
                [a, b] => quote!(vminvq_u32(vandq_u32(#a, #b))),
                _ => return None,
            };
            let slow = format_ident!("gs_x128_f2il_{f}_{t}_{unit}");
            let Block { stmts, .. } = whole(from_float(f, t, unit, x)?)?;
            Some(parse_quote!({ if #fits != !0 { return #slow(#x); } #(#stmts)* }))
        }
        _ => None,
    }
}

/// The registers of a T that the float vector `x` gives, each rounded towards zero.
fn from_float(f: &str, t: &str, unit: usize, x: &syn::Ident) -> Option<Vec<TokenStream>> {
    let s = if t.starts_with('u') { "u" } else { "s" };
    let to64 = format_ident!("vcvtq_{s}64_f64");
    Some(match (f, &t[1..], unit) {
        ("f32", "32", 32 | 64) => {
            let c = format_ident!("vcvtq_{s}32_f32");
            vec![quote!(#c(#x))]
        }
        ("f64", "64", 64) => vec![quote!(#to64(#x))],
        ("f64", "64", 32) => vec![quote!(#to64(#x.r0)), quote!(#to64(#x.r1))],
        ("f32", "64", 64) => vec![quote!(#to64(vcvt_f64_f32(vget_low_f32(#x))))],
        ("f32", "64", 32) => {
            vec![quote!(#to64(vcvt_f64_f32(vget_low_f32(#x)))), quote!(#to64(vcvt_high_f64_f32(#x)))]
        }
        ("f64", "32", _) => {
            let (narrow, combine, dup) = (format_ident!("vqmovn_{s}64"), format_ident!("vcombine_{s}32"), format_ident!("vdup_n_{s}32"));
            match unit {
                64 => vec![quote!(#combine(#narrow(#to64(#x)), #dup(0)))],
                32 => vec![quote!(#combine(#narrow(#to64(#x.r0)), #narrow(#to64(#x.r1))))],
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Integers, one to a lane of `unit` bits, from `from` bits to `to`: cut off, or extended with their
/// sign or with zeros.
fn resize(mut x: Vec<TokenStream>, mut from: usize, to: usize, unit: usize, signed: bool) -> Vec<TokenStream> {
    // In terms LLVM sees through: that lanes are all ones or zero has to stay plain to it.
    while from > to {
        let (short, high) = (format_ident!("vmovn_s{from}"), format_ident!("vmovn_high_s{from}"));
        from /= 2;
        let combine = format_ident!("vcombine_s{from}");
        x = x.chunks(2).map(|p| match p {
            [a, b] => quote!(#high(#short(::core::mem::transmute(#a)), ::core::mem::transmute(#b))),
            [a, ..] => quote!({ let __x = #short(::core::mem::transmute(#a)); #combine(__x, __x) }),
            [] => unreachable!(),
        }).collect();
    }
    while from < to {
        let s = if signed { "s" } else { "u" };
        let (long, high, low) = (format_ident!("vmovl_{s}{from}"), format_ident!("vmovl_high_{s}{from}"), format_ident!("vget_low_{s}{from}"));
        from *= 2;
        let both = from > unit;
        x = x.iter().flat_map(|x| {
            let mut r = vec![quote!(#long(#low(::core::mem::transmute(#x))))];
            if both {
                r.push(quote!(#high(::core::mem::transmute(#x))));
            }
            r
        }).collect();
    }
    x
}
