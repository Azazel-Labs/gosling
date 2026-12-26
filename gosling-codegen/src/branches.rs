//! Small matches on an enum's tag as comparisons.
//!
//! From four cases on LLVM makes a jump table. The tags of a tree or a log come in no order a CPU
//! can guess, and a wrong guess of an indirect jump costs more than the comparisons, which is what
//! gcc makes of the same C.

use quote::{quote, ToTokens};
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, Expr, Lit, Pat, Stmt};

const CASES: std::ops::RangeInclusive<usize> = 4..=6;

#[derive(Default)]
pub(crate) struct Branches(usize, bool);

impl Branches {
    fn tree(&mut self, arms: &[(i64, Expr)]) -> Expr {
        if let [(tag, body)] = arms {
            // Said again, as the tests below hide it: the next question about the same tag, which
            // is often how far on the next value is, then needs no branch of its own.
            let tag = proc_macro2::Literal::i64_unsuffixed(*tag);
            return parse_quote!({ ::core::hint::assert_unchecked(__tag == #tag); #body });
        }
        // LLVM would see that these test one value and make its table after all.
        self.0 += 1;
        let text = format!("/* {{0}} {} */", self.0);
        let half = arms.len() / 2;
        let at = proc_macro2::Literal::i64_unsuffixed(arms[half].0);
        let (a, b) = (self.tree(&arms[..half]), self.tree(&arms[half..]));
        parse_quote!(
            if {
                let mut __t = __tag;
                #[cfg(not(any(miri, target_family = "wasm")))]
                ::core::arch::asm!(#text, inout(reg) __t, options(pure, nomem, nostack, preserves_flags));
                __t < #at
            } { #a } else { #b }
        )
    }

    fn compare(&mut self, m: &syn::ExprMatch) -> Option<Expr> {
        let (last, arms) = m.arms.split_last()?;
        if !CASES.contains(&arms.len()) || !matches!(last.pat, Pat::Wild(_)) || !impossible(&last.body) {
            return None;
        }
        // A match that only picks a value LLVM does without any branch.
        let body = quote!(#(#arms)*).to_string();
        if !(body.contains("* ") || body.contains("__rd") || body.contains("offset")) {
            return None;
        }
        let mut list = Vec::new();
        for (i, a) in arms.iter().enumerate() {
            let Pat::Lit(syn::PatLit { lit: Lit::Int(n), .. }) = &a.pat else { return None };
            if a.guard.is_some() || n.base10_parse::<usize>().ok()? != i {
                return None;
            }
            list.push((i as i64, (*a.body).clone()));
        }
        let on = &m.expr;
        let tree = self.tree(&list);
        Some(parse_quote!({ let __tag = (#on) as i32; #tree }))
    }
}

fn impossible(e: &Expr) -> bool {
    e.to_token_stream().to_string().contains("unreachable")
}

impl VisitMut for Branches {
    fn visit_item_fn_mut(&mut self, f: &mut syn::ItemFn) {
        // Goose's own helpers, the size of an enum's value say, are what is asked next.
        self.1 = f.sig.ident.to_string().starts_with("gs_");
        visit_mut::visit_item_fn_mut(self, f);
    }

    fn visit_stmt_mut(&mut self, s: &mut Stmt) {
        visit_mut::visit_stmt_mut(self, s);
        if let Stmt::Expr(Expr::Match(m), _) = s {
            if let Some(e) = (!self.1).then(|| self.compare(m)).flatten() {
                *s = Stmt::Expr(e, Some(Default::default()));
            }
        }
    }

    // `__builtin_unreachable()`: Goose has checked, so no code. `c` makes it a panic.
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        visit_mut::visit_expr_mut(self, e);
        if matches!(e, Expr::Macro(m) if m.mac.path.is_ident("unreachable")) {
            *e = parse_quote!(::core::hint::unreachable_unchecked());
        }
    }
    fn visit_block_mut(&mut self, b: &mut syn::Block) {
        for s in &mut b.stmts {
            if matches!(s, Stmt::Macro(m) if m.mac.path.is_ident("unreachable")) {
                *s = parse_quote!(::core::hint::unreachable_unchecked(););
            }
        }
        visit_mut::visit_block_mut(self, b);
    }
}
