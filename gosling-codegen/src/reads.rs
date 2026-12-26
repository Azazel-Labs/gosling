//! Numbers read a byte at a time as one read.
//!
//! `b[0] | b[1] as u64 << 8 | ..` is the only way Goose has to read a number out of bytes. LLVM makes one load of it,
//! but only if nothing else wants a part of the result: a hash that shifts the top byte out, or a comparison of the
//! lower half, and it is up to eight loads. So it gets the one load to start with.

use crate::lower::bare;
use std::collections::HashMap;
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, BinOp, Expr, Ident, Lit, Pat, Stmt};

/// Pointers to bytes that were just copied from a slice, by the slice they are of.
#[derive(Default)]
pub(crate) struct Reads(HashMap<Ident, String>);

/// The value of a constant expression, as far as Goose's shifts and offsets have them.
fn constant(e: &Expr) -> Option<u64> {
    match bare(e) {
        Expr::Lit(l) => match &l.lit {
            Lit::Int(n) => n.base10_parse().ok(),
            _ => None,
        },
        Expr::Cast(c) => constant(&c.expr),
        Expr::Binary(b) if matches!(b.op, BinOp::BitAnd(_)) => Some(constant(&b.left)? & constant(&b.right)?),
        _ => None,
    }
}

/// How many bytes an unsigned type of more than one has.
fn bytes(t: &syn::Type) -> Option<usize> {
    let syn::Type::Path(p) = t else { return None };
    match p.path.get_ident()?.to_string().as_str() {
        "gs_u64" | "uint64_t" => Some(8),
        "gs_u32" | "uint32_t" => Some(4),
        "gs_u16" | "uint16_t" => Some(2),
        _ => None,
    }
}

/// One byte of a number: where it is read from, in which type, and how far it is shifted.
struct Byte<'a> {
    of: &'a Ident,
    at: u64,
    size: usize,
    shift: u64,
}

/// `(__rd(t.offset(at)) as T) << shift`
fn byte(e: &Expr) -> Option<Byte<'_>> {
    let (e, shift) = match bare(e) {
        Expr::Binary(b) if matches!(b.op, BinOp::Shl(_)) => (bare(&b.left), constant(&b.right)?),
        e => (e, 0),
    };
    let Expr::Cast(c) = e else { return None };
    let size = bytes(&c.ty)?;
    let Expr::Call(call) = bare(&c.expr) else { return None };
    if !matches!(bare(&call.func), Expr::Path(p) if p.path.is_ident("__rd")) || call.args.len() != 1 {
        return None;
    }
    let Expr::MethodCall(m) = bare(&call.args[0]) else { return None };
    if m.method != "offset" || m.args.len() != 1 {
        return None;
    }
    let Expr::Path(p) = bare(&m.receiver) else { return None };
    Some(Byte { of: p.path.get_ident()?, at: constant(&m.args[0])?, size, shift })
}

impl Reads {
    fn number(&self, e: &Expr) -> Option<Expr> {
        let mut terms = Vec::new();
        let mut rest = bare(e);
        while let Expr::Binary(b) = rest {
            if !matches!(b.op, BinOp::BitOr(_)) {
                break;
            }
            terms.push(byte(&b.right)?);
            rest = bare(&b.left);
        }
        if terms.is_empty() {
            return None;
        }
        terms.push(byte(rest)?);
        terms.reverse();
        let first = &terms[0];
        let slice = self.0.get(first.of)?;
        let whole = terms.len() == first.size
            && terms.iter().enumerate().all(|(i, t)| {
                t.size == first.size
                    && t.shift == 8 * i as u64
                    && t.at == first.at + i as u64
                    && self.0.get(t.of) == Some(slice)
            });
        if !whole {
            return None;
        }
        let ty = quote::format_ident!("u{}", 8 * first.size);
        let (of, at) = (first.of, proc_macro2::Literal::u64_unsuffixed(first.at));
        Some(parse_quote!((#ty::from_le(::core::ptr::read_unaligned(#of.offset(#at as isize) as *const #ty)))))
    }
}

impl VisitMut for Reads {
    fn visit_block_mut(&mut self, b: &mut syn::Block) {
        let outside = std::mem::take(&mut self.0);
        for s in &mut b.stmts {
            // `let mut t: *mut uint8_t = b.data;`
            if let Stmt::Local(l) = s {
                if let (Pat::Type(p), Some(init)) = (&l.pat, &l.init) {
                    if let (Pat::Ident(name), syn::Type::Ptr(to), Expr::Field(f)) = (&*p.pat, &*p.ty, bare(&init.expr)) {
                        let byte = matches!(&*to.elem, syn::Type::Path(p) if p.path.is_ident("uint8_t") || p.path.is_ident("gs_u8"));
                        let data = matches!(&f.member, syn::Member::Named(n) if n == "data");
                        if let (true, true, Expr::Path(of)) = (byte, data, bare(&f.base)) {
                            self.0.insert(name.ident.clone(), quote::quote!(#of).to_string());
                            continue;
                        }
                    }
                }
            }
            visit_mut::visit_stmt_mut(self, s);
            // The slice may be another one from here on.
            self.0.clear();
        }
        self.0 = outside;
    }

    fn visit_expr_mut(&mut self, e: &mut Expr) {
        if let Some(one) = self.number(e) {
            *e = one;
        } else {
            visit_mut::visit_expr_mut(self, e);
        }
    }
}
