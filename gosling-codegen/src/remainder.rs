//! Goose's `%` by a constant above zero, which rounds down where C's rounds to zero.
//!
//! The C divides, multiplies back and then adds the divisor if the result is negative. LLVM keeps all
//! three steps, and may do them in 32 bits with more steps still. `gosling::__rt::floor_rem` takes one.

use crate::lower::bare;
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, BinOp, Expr, Lit, Stmt};

pub(crate) struct Remainders;

/// `n` in `n as T as int64_t`, if that is all there is to it.
fn literal(e: &Expr) -> Option<i64> {
    match bare(e) {
        Expr::Cast(c) => literal(&c.expr),
        Expr::Lit(l) => match &l.lit {
            Lit::Int(n) => n.base10_parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

fn is_i64(e: &Expr) -> bool {
    matches!(bare(e), Expr::Cast(c) if matches!(&*c.ty, syn::Type::Path(p) if p.path.is_ident("int64_t")))
}

/// `t = a % N as int64_t;`
fn remainder(s: &Stmt) -> Option<(&syn::Ident, &Expr, i64)> {
    let Stmt::Expr(Expr::Assign(a), Some(_)) = s else { return None };
    let (Expr::Path(t), Expr::Binary(b)) = (bare(&a.left), bare(&a.right)) else { return None };
    let n = literal(&b.right)?;
    (matches!(b.op, BinOp::Rem(_)) && is_i64(&b.right) && n > 2 && !(n as u64).is_power_of_two())
        .then_some((t.path.get_ident()?, &*b.left, n))
}

/// `if t < 0 { .. } else { t }`
fn rounds_down(e: &Expr, t: &syn::Ident) -> bool {
    let is_t = |e: &Expr| matches!(bare(e), Expr::Path(p) if p.path.is_ident(t));
    let Expr::If(i) = e else { return false };
    let Expr::Binary(c) = bare(&i.cond) else { return false };
    let Some((_, other)) = &i.else_branch else { return false };
    let Expr::Block(other) = &**other else { return false };
    matches!(c.op, BinOp::Lt(_))
        && is_t(&c.left)
        && literal(&c.right) == Some(0)
        && matches!(&other.block.stmts[..], [Stmt::Expr(e, None)] if is_t(e))
}

impl VisitMut for Remainders {
    fn visit_block_mut(&mut self, b: &mut syn::Block) {
        visit_mut::visit_block_mut(self, b);
        let n = b.stmts.len();
        if n < 2 {
            return;
        }
        let Some((t, a, d)) = remainder(&b.stmts[n - 2]) else { return };
        let d = proc_macro2::Literal::i64_unsuffixed(d);
        let (t, set) = (t.clone(), parse_quote!(#t = __rt::floor_rem::<#d>(#a);));
        let Stmt::Expr(end, None) = &mut b.stmts[n - 1] else { return };
        // A smaller type's is worked out in this one and then made that type again.
        let mut end = end;
        loop {
            end = match end {
                Expr::Paren(p) => &mut p.expr,
                Expr::Cast(c) => &mut c.expr,
                _ => break,
            }
        }
        if rounds_down(end, &t) {
            *end = parse_quote!(#t);
            b.stmts[n - 2] = set;
        }
    }
}
