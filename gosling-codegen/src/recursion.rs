//! Inlines recursive functions into themselves a few levels deep, which gcc does and LLVM does not,
//! and small functions into their callers.
//! A small function walking a tree spends most of its time on calls.

use quote::{format_ident, ToTokens};
use std::collections::HashSet;
use syn::visit::{self, Visit};
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, Expr, Item, ItemFn};

/// Most tokens all copies of a function may have together, and most levels.
const BUDGET: usize = 5000;
const DEPTH: usize = 6;
/// A function that calls itself in several places has copies that multiply. Up to this many tokens
/// three levels are worth it all the same; from there on they lose more than the calls cost.
const SMALL: usize = 1040;
/// Most tokens of a function that goes into all its callers.
const LEAF: usize = 270;

/// Small functions that call no others of the program, into wherever they are called. LLVM counts what
/// happens when a check fails against them, and leaves some out that are a few instructions.
pub(crate) fn inline_leaves(items: &mut [Item]) {
    let own: HashSet<String> = items.iter().filter_map(|i| match i {
        Item::Fn(f) if !f.sig.ident.to_string().starts_with("gs_") => Some(f.sig.ident.to_string()),
        _ => None,
    }).collect();
    for item in items {
        let Item::Fn(f) = item else { continue };
        let name = f.sig.ident.to_string();
        if name.starts_with("gs_") || !matches!(f.vis, syn::Visibility::Inherited) || name == "main" || !plain(f) {
            continue;
        }
        let size = count(f.block.to_token_stream());
        if size > LEAF || Work::of(f, &own) {
            continue;
        }
        f.attrs.retain(|a| !a.path().is_ident("inline"));
        f.attrs.push(parse_quote!(#[inline(always)]));
    }
}

pub(crate) fn unroll(items: &mut Vec<Item>) {
    let mut out = Vec::with_capacity(items.len());
    let heavy: HashSet<String> = items.iter().filter_map(|i| match i {
        Item::Fn(f) if Work::of(f, &HashSet::new()) => Some(f.sig.ident.to_string()),
        _ => None,
    }).collect();
    for item in items.drain(..) {
        let Item::Fn(mut f) = item else {
            out.push(item);
            continue;
        };
        let name = f.sig.ident.clone();
        let calls = Calls::of(&mut f, &name);
        let depth = if !name.to_string().starts_with("gs_") && plain(&f) && !Work::of(&f, &heavy) { levels(&f, calls) } else { 0 };
        let level = |k: usize| if k == 0 || k > depth { name.clone() } else { format_ident!("{name}__in{k}") };
        for k in 1..=depth {
            let mut copy = f.clone();
            copy.sig.ident = level(k);
            copy.attrs = vec![parse_quote!(#[inline(always)])];
            Calls { from: &name, to: Some(level(k + 1)), n: 0 }.visit_block_mut(&mut copy.block);
            out.push(Item::Fn(copy));
        }
        if depth > 0 {
            Calls { from: &name, to: Some(level(1)), n: 0 }.visit_block_mut(&mut f.block);
        }
        out.push(Item::Fn(f));
    }
    *items = out;
}

/// No attribute that says how to compile it, `inline` hints aside.
fn plain(f: &ItemFn) -> bool {
    f.attrs.iter().all(|a| {
        let t = a.to_token_stream().to_string();
        !(t.contains("never") || t.contains("cold") || t.contains("target_feature"))
    })
}

/// Whether a function has a loop in a loop, or calls one of `heavy`. Next to that a call costs
/// nothing, and more copies only take up more of the instruction cache.
struct Work<'a> {
    heavy: &'a HashSet<String>,
    depth: usize,
    found: bool,
}
impl Work<'_> {
    fn of(f: &ItemFn, heavy: &HashSet<String>) -> bool {
        let mut w = Work { heavy, depth: 0, found: false };
        w.visit_item_fn(f);
        w.found
    }
}
impl<'ast> Visit<'ast> for Work<'_> {
    fn visit_expr(&mut self, e: &'ast Expr) {
        let inner = matches!(e, Expr::While(_) | Expr::Loop(_) | Expr::ForLoop(_)) as usize;
        self.depth += inner;
        self.found |= self.depth > 1;
        if let Expr::Call(c) = e {
            if let Expr::Path(p) = &*c.func {
                self.found |= p.path.segments.last().is_some_and(|s| s.ident == "matrix_product");
                self.found |= p.path.get_ident().is_some_and(|i| self.heavy.contains(&i.to_string()));
            }
        }
        visit::visit_expr(self, e);
        self.depth -= inner;
    }
}

fn levels(f: &ItemFn, calls: usize) -> usize {
    if calls == 0 {
        return 0;
    }
    let size = count(f.block.to_token_stream());
    if calls > 1 && size <= SMALL {
        return 3;
    }
    let (mut depth, mut copies, mut total) = (0, 1, size);
    while depth < DEPTH {
        copies *= calls;
        total += copies * size;
        if total > BUDGET {
            break;
        }
        depth += 1;
    }
    depth
}

fn count(t: proc_macro2::TokenStream) -> usize {
    t.into_iter()
        .map(|t| match t {
            proc_macro2::TokenTree::Group(g) => 1 + count(g.stream()),
            _ => 1,
        })
        .sum()
}

struct Calls<'a> {
    from: &'a syn::Ident,
    to: Option<syn::Ident>,
    n: usize,
}
impl Calls<'_> {
    fn of(f: &mut ItemFn, name: &syn::Ident) -> usize {
        let mut c = Calls { from: name, to: None, n: 0 };
        c.visit_block_mut(&mut f.block);
        c.n
    }
}
impl VisitMut for Calls<'_> {
    fn visit_expr_call_mut(&mut self, c: &mut syn::ExprCall) {
        if let Expr::Path(p) = &mut *c.func {
            if p.path.is_ident(self.from) {
                self.n += 1;
                if let Some(to) = &self.to {
                    p.path = to.clone().into();
                }
            }
        }
        visit_mut::visit_expr_call_mut(self, c);
    }
}
