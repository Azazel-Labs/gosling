//! Products of small matrices kept in flat arrays:
//!
//! ```text
//! for i in R { for j in C { var s = 0.0; for k in K { s = s + a[i * K + k] * b[k * C + j]; } w[i * C + j] = s; } }
//! ```
//!
//! A compiler has to load everything again after each store to `w`, which may be `a` or `b`, and then
//! does one number at a time. `gosling::__rt::matrix_product` looks whether it is, and if not works on
//! a row at once, with every sum made in the same order. Rows or columns, whichever lie together.

use crate::lower::bare;
use proc_macro2::{Literal, TokenStream, TokenTree};
use quote::{quote, ToTokens};
use std::collections::HashMap;
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, BinOp, Expr, Lit, Pat, Stmt};

/// How far the sizes may go. Beyond four a loop is worth a compiler's while.
const SIZES: std::ops::RangeInclusive<i64> = 2..=4;

pub(crate) fn products(f: &mut syn::ItemFn) {
    // Nothing to look for in most functions.
    let mut words = HashMap::new();
    count(f.block.to_token_stream(), &mut words);
    if words.get("while").is_none_or(|n| *n < 3) {
        return;
    }
    let types = types(&f.block);
    Products { words, types }.visit_block_mut(&mut f.block);
}

struct Products {
    /// How often each word is in the function.
    words: HashMap<String, usize>,
    types: HashMap<String, String>,
}

impl VisitMut for Products {
    fn visit_block_mut(&mut self, b: &mut syn::Block) {
        visit_mut::visit_block_mut(self, b);
        let mut at = 2;
        while at < b.stmts.len() {
            if let Some(call) = self.product(&b.stmts[at - 2..=at]) {
                b.stmts.splice(at - 2..=at, [call]);
            }
            at += 1;
        }
    }
}

/// `start + i * per[0] + j * per[1] + k * per[2]`
#[derive(Clone, Copy, PartialEq)]
struct Linear {
    start: i64,
    per: [i64; 3],
}

struct Loop<'a> {
    var: String,
    n: i64,
    body: &'a [Stmt],
}

fn name(e: &Expr) -> Option<String> {
    match bare(e) {
        Expr::Path(p) => p.path.get_ident().map(|i| i.to_string()),
        _ => None,
    }
}

fn uncast(e: &Expr) -> &Expr {
    match bare(e) {
        Expr::Cast(c) => uncast(&c.expr),
        e => e,
    }
}

fn literal(e: &Expr) -> Option<i64> {
    match uncast(e) {
        Expr::Lit(syn::ExprLit { lit: Lit::Int(n), .. }) => n.base10_parse().ok(),
        _ => None,
    }
}

fn zero(e: &Expr) -> bool {
    matches!(uncast(e), Expr::Lit(syn::ExprLit { lit: Lit::Float(n), .. }) if n.base10_parse::<f64>().is_ok_and(|v| v.to_bits() == 0))
}

fn assign(s: &Stmt) -> Option<(String, &Expr)> {
    let Stmt::Expr(Expr::Assign(a), Some(_)) = s else { return None };
    Some((name(&a.left)?, &*a.right))
}

/// `t = N; let mut v = 0; while v < t { body; v += 1; }`, as Goose's `for v in N` comes out.
fn counted(s: &[Stmt]) -> Option<Loop<'_>> {
    let [bound, Stmt::Local(l), Stmt::Expr(Expr::While(w), _)] = s else { return None };
    let (bound, n) = assign(bound)?;
    let n = literal(n).filter(|n| SIZES.contains(n))?;
    let Pat::Type(p) = &l.pat else { return None };
    let Pat::Ident(var) = &*p.pat else { return None };
    let var = var.ident.to_string();
    let Expr::Binary(c) = bare(&w.cond) else { return None };
    let (last, body) = w.body.stmts.split_last()?;
    let Stmt::Expr(Expr::Binary(step), Some(_)) = last else { return None };
    (literal(&l.init.as_ref()?.expr) == Some(0)
        && w.label.is_none()
        && matches!(c.op, BinOp::Lt(_))
        && name(&c.left)? == var
        && name(&c.right)? == bound
        && matches!(step.op, BinOp::AddAssign(_))
        && name(&step.left)? == var
        && literal(&step.right) == Some(1))
    .then_some(Loop { var, n, body })
}

type Known = HashMap<String, Linear>;

fn linear(e: &Expr, known: &Known) -> Option<Linear> {
    let e = uncast(e);
    if let Some(n) = literal(e) {
        return Some(Linear { start: n, per: [0; 3] });
    }
    let (op, a, b) = match e {
        Expr::Path(_) => return known.get(&name(e)?).copied(),
        Expr::MethodCall(m) if m.args.len() == 1 => (m.method.to_string(), &*m.receiver, &m.args[0]),
        Expr::Binary(b) => {
            let op = match b.op {
                BinOp::Add(_) => "wrapping_add",
                BinOp::Mul(_) => "wrapping_mul",
                _ => return None,
            };
            (op.to_string(), &*b.left, &*b.right)
        }
        _ => return None,
    };
    let (a, b) = (linear(a, known)?, linear(b, known)?);
    let all = |f: &dyn Fn(i64, i64) -> Option<i64>| {
        let mut per = [0; 3];
        for (i, p) in per.iter_mut().enumerate() {
            *p = f(a.per[i], b.per[i])?;
        }
        Some(Linear { start: f(a.start, b.start)?, per })
    };
    match &*op {
        "wrapping_add" => all(&|x, y| x.checked_add(y)),
        "wrapping_mul" if b.per == [0; 3] => all(&|x, _| x.checked_mul(b.start)),
        "wrapping_mul" if a.per == [0; 3] => all(&|_, y| y.checked_mul(a.start)),
        _ => None,
    }
}

/// An element of a fixed array: the array, and which.
fn element<'a>(e: &'a Expr, known: &Known) -> Option<(&'a Expr, Linear)> {
    let Expr::Index(x) = bare(e) else { return None };
    // One place throughout, of nothing that the loops set.
    let mut place = bare(&x.expr);
    loop {
        place = match place {
            Expr::Field(f) => bare(&f.base),
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => bare(&u.expr),
            Expr::Path(_) if !known.contains_key(&name(place)?) => break,
            _ => return None,
        }
    }
    Some((&x.expr, linear(&x.index, known)?))
}

/// The assignments that only work out an index.
fn indices<'a>(mut s: &'a [Stmt], known: &mut Known) -> &'a [Stmt] {
    while let Some((first, rest)) = s.split_first() {
        let Some((t, e)) = assign(first) else { break };
        let Some(v) = linear(e, known) else { break };
        known.insert(t, v);
        s = rest;
    }
    s
}

impl Products {
    fn product(&self, s: &[Stmt]) -> Option<Stmt> {
        let i = counted(s)?;
        let one = |at: usize| {
            let mut per = [0; 3];
            per[at] = 1;
            Linear { start: 0, per }
        };
        let mut known = Known::from([(i.var.clone(), one(0))]);
        let j = counted(i.body)?;
        known.insert(j.var.clone(), one(1));

        // s = 0.0; for k { .. } t = ..; w[t] = s;
        let (first, rest) = j.body.split_first()?;
        let (sum, from) = assign(first)?;
        if !zero(from) || rest.len() < 4 {
            return None;
        }
        let k = counted(&rest[..3])?;
        known.insert(k.var.clone(), one(2));
        let [Stmt::Expr(Expr::Assign(add), Some(_))] = indices(k.body, &mut known) else { return None };
        let Expr::Binary(plus) = bare(&add.right) else { return None };
        let Expr::Binary(times) = bare(&plus.right) else { return None };
        if name(&add.left)? != sum
            || name(&plus.left)? != sum
            || !matches!(plus.op, BinOp::Add(_))
            || !matches!(times.op, BinOp::Mul(_))
        {
            return None;
        }
        let (a, b) = (element(&times.left, &known)?, element(&times.right, &known)?);

        let [Stmt::Expr(Expr::Assign(store), Some(_))] = indices(&rest[3..], &mut known) else { return None };
        let same = match bare(&store.right) {
            Expr::Cast(c) => {
                let to = c.ty.to_token_stream().to_string();
                match &**self.types.get(&sum)? {
                    "gs_f32" => to.ends_with("c_float") || to == "gs_f32",
                    "gs_f64" => to.ends_with("c_double") || to == "gs_f64",
                    _ => false,
                }
            }
            _ => true,
        };
        if !same || name(uncast(&store.right))? != sum {
            return None;
        }
        let w = element(&store.left, &known)?;

        // Nothing the loops set may be used elsewhere. One more mention is its declaration.
        let mut inside = HashMap::new();
        s.iter().for_each(|s| count(s.to_token_stream(), &mut inside));
        let bound = |s: &[Stmt]| assign(&s[0]).map(|x| x.0);
        let set = known.keys().cloned().chain([Some(sum), bound(s), bound(i.body), bound(&rest[..3])].into_iter().flatten());
        for v in set {
            if self.words.get(&v)? > &(inside.get(&v)? + 1) {
                return None;
            }
        }

        // The output's direction that lies together, in it and in one factor, which the other does not
        // depend on; the other factor is one number per sum and step.
        let sizes = [i.n, j.n];
        for (along, across) in [(1, 0), (0, 1)] {
            for (one, many) in [(a, b), (b, a)] {
                let (o, m, r) = (one.1, many.1, w.1);
                let fits = r.per[along] == 1 && m.per[along] == 1 && m.per[across] == 0 && o.per[along] == 0;
                // Rows of the result apart from each other.
                if !fits || r.per[2] != 0 || m.per[2] == 0 || r.per[across] < sizes[along] {
                    continue;
                }
                let positive = [o, m, r].iter().all(|l| l.start >= 0 && l.per.iter().all(|p| *p >= 0));
                if !positive {
                    continue;
                }
                let n = |v: i64| Literal::i64_unsuffixed(v);
                let (rows, lanes, steps) = (n(sizes[across]), n(sizes[along]), n(k.n));
                let (o0, oa, ok) = (n(o.start), n(o.per[across]), n(o.per[2]));
                let (m0, mk, w0, wa) = (n(m.start), n(m.per[2]), n(r.start), n(r.per[across]));
                let inner = along == 1;
                let (one, many, w) = (one.0, many.0, w.0);
                return Some(parse_quote!(
                    __rt::matrix_product::<_, _, _, _, #rows, #lanes, #steps, #o0, #oa, #ok, #m0, #mk, #w0, #wa, #inner>(
                        &raw const #one, &raw const #many, &raw mut #w,
                    );
                ));
            }
        }
        None
    }
}

fn count(t: TokenStream, words: &mut HashMap<String, usize>) {
    for t in t {
        match t {
            TokenTree::Group(g) => count(g.stream(), words),
            TokenTree::Ident(i) => *words.entry(i.to_string()).or_default() += 1,
            _ => {}
        }
    }
}

/// The types of the function's variables, as it names them.
fn types(b: &syn::Block) -> HashMap<String, String> {
    struct Types(HashMap<String, String>);
    impl<'ast> syn::visit::Visit<'ast> for Types {
        fn visit_pat_type(&mut self, p: &'ast syn::PatType) {
            if let Pat::Ident(i) = &*p.pat {
                let ty = &p.ty;
                self.0.insert(i.ident.to_string(), quote!(#ty).to_string());
            }
        }
    }
    let mut t = Types(HashMap::new());
    syn::visit::Visit::visit_block(&mut t, b);
    t.0
}
