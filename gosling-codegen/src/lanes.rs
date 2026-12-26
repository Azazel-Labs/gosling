//! Goose's lane code, said the way LLVM compiles well.
//!
//! Goose writes `simd for` loops with one small function per lane operation. Some of those, put
//! plainly, come out of LLVM much slower than out of gcc. These are the ones found by comparing
//! the two on Goose's own kernels; every replacement computes the same bits.

use quote::{format_ident, quote};
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, Block, Expr, Stmt};

/// Another body for the lane operation `name`, if it has one here.
pub(crate) fn body(name: &str, sig: &syn::Signature) -> Option<Block> {
    let (width, op) = name.strip_prefix("gs_x")?.split_once('_')?;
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
    // C's cast is undefined out of range, where Goose does not use the result, and is this
    // instruction in range. The lane by lane original costs a call, and Rust's `as` saturates.
    if op == "conv_f32_i32_32" {
        let x = p.first()?;
        let f = match width {
            "128" => quote!(_mm_cvttps_epi32),
            "256" => quote!(_mm256_cvttps_epi32),
            _ => quote!(_mm512_cvttps_epi32),
        };
        return Some(parse_quote!({ #f(#x) }));
    }
    // An AVX-512 mask is an integer to Rust, and LLVM will do an integer's arithmetic in general
    // registers, with a round trip of six cycles in the middle of a loop. Said as a comparison of
    // vectors, the same thing stays in the mask registers and is one instruction or none.
    let (op, unit) = op.rsplit_once('_')?;
    if width != "512" || !matches!(unit, "8" | "16" | "32" | "64") {
        return None;
    }
    let set = format_ident!("_mm512_maskz_set1_epi{unit}");
    let blend = format_ident!("_mm512_mask_blend_epi{unit}");
    let ne = format_ident!("_mm512_cmpneq_epi{unit}_mask");
    let ne_and = format_ident!("_mm512_mask_cmpneq_epi{unit}_mask");
    let eq = format_ident!("_mm512_cmpeq_epi{unit}_mask");
    let zero = quote!(_mm512_setzero_si512());
    let e = match (op, &p[..]) {
        ("mand", [a, b]) => quote!(#ne_and(#a, #set(#b, -1), #zero)),
        ("mandn", [a, b]) => quote!({ let __n = #eq(#set(#b, -1), #zero); #ne_and(#a, #set(__n, -1), #zero) }),
        ("mor", [a, b]) => quote!(#ne(#blend(#b, #set(#a, -1), #set(#b, -1)), #zero)),
        ("mxor", [a, b]) => quote!(#ne(#set(#a, -1), #set(#b, -1))),
        ("mnot", [a]) => quote!(#eq(#set(#a, -1), #zero)),
        ("msel", [m, a, b]) => quote!(#ne(#blend(#m, #set(#b, -1), #set(#a, -1)), #zero)),
        _ => return None,
    };
    Some(parse_quote!({ #e }))
}

/// Shortens the chains between one round of a masked loop and the next, in AVX-512 versions.
///
/// * `t = x & y; m = m & t`, a loop's condition: y, tested last, comes last. So
///   `t = m & x; m = t & y`, with a barrier to keep LLVM from changing it back.
/// * `v = sel(m, f(v), v)`, a loop's variable: LLVM would make f's last operation a masked one,
///   which has to wait for m. Behind a barrier f goes ahead, and a blend follows.
pub(crate) fn order_masks(block: &mut Block, name: &str) {
    if name.ends_with("_simd2") || name.contains("_simd2_") {
        Order.visit_block_mut(block);
    }
}

struct Order;

/// The operation and arguments of a call to `gs_x512_...`.
fn lane_call(e: &Expr) -> Option<(String, Vec<Expr>)> {
    let Expr::Call(c) = e else { return None };
    let Expr::Path(f) = &*c.func else { return None };
    let op = f.path.get_ident()?.to_string().strip_prefix("gs_x512_")?.to_string();
    Some((op, c.args.iter().cloned().collect()))
}

impl VisitMut for Order {
    fn visit_block_mut(&mut self, b: &mut Block) {
        for i in 1..b.stmts.len() {
            let (head, tail) = b.stmts.split_at_mut(i);
            let (Stmt::Local(l), Stmt::Expr(Expr::Assign(a), _)) = (&mut head[i - 1], &mut tail[0]) else { continue };
            let Some(init) = &mut l.init else { continue };
            let Some((op, xy)) = lane_call(&init.expr) else { continue };
            let Some((op2, mt)) = lane_call(&a.right) else { continue };
            let t = match &l.pat {
                syn::Pat::Type(t) => &t.pat,
                p => p,
            };
            let syn::Pat::Ident(t) = t else { continue };
            let t = &t.ident;
            let is_t = |e: &Expr| matches!(e, Expr::Path(p) if p.path.is_ident(t));
            if !op.starts_with("mand_") || op != op2 || xy.len() != 2 || mt.len() != 2 {
                continue;
            }
            if !(is_t(&mt[1]) && mt[0] == *a.left) || xy.iter().any(|e| !matches!(e, Expr::Path(_))) {
                continue;
            }
            // `t` keeps its name but not its value, so nothing else may read it. Goose's
            // temporaries of this shape are read once; `reads` makes sure.
            let (m, x, y) = (&mt[0], &xy[0], &xy[1]);
            if tail[1..].iter().any(|s| reads(s, t)) {
                continue;
            }
            let and = format_ident!("gs_x512_{op}");
            let barrier = barrier("kreg", quote!(#and(#m, #x)));
            init.expr = Box::new(barrier);
            let right = parse_quote!(#and(#t, #y));
            let Stmt::Expr(Expr::Assign(a), _) = &mut tail[0] else { unreachable!() };
            a.right = right;
        }
        visit_mut::visit_block_mut(self, b);
    }

    fn visit_expr_assign_mut(&mut self, a: &mut syn::ExprAssign) {
        if let (Some((op, args)), Expr::Call(call)) = (lane_call(&a.right), &mut *a.right) {
            // Values of one register; the wider ones are structs of several.
            let one = matches!(op.as_str(), "sel_f32_32" | "sel_i32_32" | "sel_u32_32" | "sel_f64_64" | "sel_i64_64" | "sel_u64_64");
            if one && args.len() == 3 && args[2] == *a.left {
                let v = &args[1];
                call.args[1] = barrier("zmm_reg", quote!(#v));
            }
        }
        visit_mut::visit_expr_assign_mut(self, a);
    }
}

fn reads(s: &Stmt, id: &syn::Ident) -> bool {
    struct Find<'a>(&'a syn::Ident, bool);
    impl VisitMut for Find<'_> {
        fn visit_expr_path_mut(&mut self, p: &mut syn::ExprPath) {
            self.1 |= p.path.is_ident(self.0);
        }
    }
    let mut f = Find(id, false);
    f.visit_stmt_mut(&mut s.clone());
    f.1
}

/// No instructions, but LLVM cannot see through it.
fn barrier(class: &str, e: proc_macro2::TokenStream) -> Expr {
    let class = format_ident!("{class}");
    parse_quote!({
        let mut __b = #e;
        #[cfg(not(miri))]
        ::core::arch::asm!("/* {0} */", inout(#class) __b, options(pure, nomem, nostack, preserves_flags));
        __b
    })
}
