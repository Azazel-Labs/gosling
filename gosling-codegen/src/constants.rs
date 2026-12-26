//! Globals that are set once, to a constant, as constants.
//!
//! In C they are static data that nothing else points at, which a C compiler sees through. Here they
//! are the thread's, and LLVM has to load them again after every store through a pointer.

use crate::lower::{bare, strip};
use quote::{format_ident, quote};
use std::collections::{HashMap, HashSet};
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, BinOp, Expr, Item, Member, Pat, Stmt, UnOp};

const INIT: &str = "gs_init_globals";
const BLOCK: &str = "gs_globals_t";

/// `x` of the program's globals.
fn global(e: &Expr) -> Option<String> {
    let Expr::Field(f) = e else { return None };
    let Member::Named(id) = &f.member else { return None };
    let is = match bare(&f.base) {
        Expr::Path(p) => p.path.is_ident(crate::lower::GLOBALS),
        // Through the thread's pointer, in a program with threads.
        Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => {
            matches!(bare(&u.expr), Expr::Cast(c) if { let t = &c.ty; quote!(#t).to_string().contains(BLOCK) })
        }
        _ => false,
    };
    is.then(|| id.to_string())
}

/// A number written out, or arithmetic on such.
fn constant(e: &Expr) -> bool {
    match bare(e) {
        Expr::Lit(_) => true,
        Expr::Unary(u) => matches!(u.op, UnOp::Neg(_)) && constant(&u.expr),
        Expr::Cast(c) => constant(&c.expr),
        Expr::Path(p) => {
            let p = p.path.segments.iter().map(|s| s.ident.to_string()).collect::<Vec<_>>();
            p.len() > 2 && p[0] == "core" && matches!(&*p[1], "f32" | "f64")
        }
        _ => false,
    }
}

/// The constants `init` gives globals, up to where it first does anything else.
fn initial(init: &syn::ItemFn) -> HashMap<String, Expr> {
    let mut temps: HashMap<String, syn::ExprStruct> = HashMap::new();
    let mut found = HashMap::new();
    for s in &init.block.stmts {
        match s {
            Stmt::Local(l) => {
                let (Pat::Type(t), Some(i)) = (&l.pat, &l.init) else { break };
                let Pat::Ident(id) = &*t.pat else { break };
                match &*i.expr {
                    Expr::Struct(s) if s.fields.iter().all(|f| constant(&f.expr)) => {
                        temps.insert(id.ident.to_string(), s.clone());
                    }
                    Expr::Struct(_) | Expr::Lit(_) => {}
                    _ => break,
                }
            }
            Stmt::Expr(Expr::Assign(a), _) => {
                if let Some(name) = global(bare(&a.left)) {
                    match bare(&a.right) {
                        v if constant(v) => found.insert(name, v.clone()),
                        Expr::Path(p) => match p.path.get_ident().and_then(|t| temps.get(&t.to_string())) {
                            Some(s) => found.insert(name, Expr::Struct(s.clone())),
                            None => break,
                        },
                        _ => break,
                    };
                    continue;
                }
                let Expr::Field(f) = bare(&a.left) else { break };
                let (Expr::Path(p), true) = (bare(&f.base), constant(&a.right)) else { break };
                let Some(s) = p.path.get_ident().and_then(|t| temps.get_mut(&t.to_string())) else { break };
                let Some(to) = s.fields.iter_mut().find(|x| x.member == f.member) else { break };
                to.expr = (*a.right).clone();
            }
            _ => break,
        }
    }
    found
}

/// Globals that something other than a read is done with.
struct Touched<'a>(&'a mut HashMap<String, usize>);
impl Touched<'_> {
    fn touch(&mut self, mut e: &Expr) {
        loop {
            e = bare(e);
            if let Some(name) = global(e) {
                *self.0.entry(name).or_default() += 1;
                return;
            }
            e = match e {
                Expr::Field(f) => &f.base,
                Expr::Index(x) => &x.expr,
                _ => return,
            };
        }
    }
}
impl VisitMut for Touched<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        match e {
            Expr::Assign(a) => self.touch(&a.left),
            Expr::Binary(b) if assigns(&b.op) => self.touch(&b.left),
            Expr::Reference(r) => self.touch(&r.expr),
            Expr::RawAddr(r) => self.touch(&r.expr),
            Expr::MethodCall(m) => self.touch(&m.receiver),
            _ => {}
        }
        visit_mut::visit_expr_mut(self, e);
    }
    /// Nothing is known of what a macro does with its text.
    fn visit_macro_mut(&mut self, m: &mut syn::Macro) {
        let text = m.tokens.to_string();
        if text.contains(crate::lower::GLOBALS) || text.contains(BLOCK) {
            self.0.insert(String::new(), 1);
        }
    }
}

fn assigns(op: &BinOp) -> bool {
    use BinOp::*;
    matches!(op, AddAssign(_) | SubAssign(_) | MulAssign(_) | DivAssign(_) | RemAssign(_) | BitXorAssign(_)
        | BitAndAssign(_) | BitOrAssign(_) | ShlAssign(_) | ShrAssign(_))
}

struct Reads<'a> {
    constants: &'a HashMap<String, Expr>,
    used: HashSet<String>,
}
impl VisitMut for Reads<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        if let Some(name) = global(strip(e)).filter(|n| self.constants.contains_key(n)) {
            let id = format_ident!("__const_{name}");
            *e = parse_quote!(#id);
            self.used.insert(name);
            return;
        }
        visit_mut::visit_expr_mut(self, e);
    }
}

pub(crate) fn fold(items: &mut Vec<Item>) {
    let Some(mut constants) = items.iter().find_map(|i| match i {
        Item::Fn(f) if f.sig.ident == INIT => Some(initial(f)),
        _ => None,
    }) else {
        return;
    };
    let mut touched = HashMap::new();
    items.iter_mut().for_each(|i| Touched(&mut touched).visit_item_mut(i));
    if touched.contains_key("") {
        return;
    }
    // Its one assignment is the one in INIT.
    constants.retain(|name, _| touched.get(name) == Some(&1));
    let mut reads = Reads { constants: &constants, used: HashSet::new() };
    for i in items.iter_mut() {
        if !matches!(i, Item::Fn(f) if f.sig.ident == INIT) {
            reads.visit_item_mut(i);
        }
    }
    let used = reads.used;
    let types = items.iter().find_map(|i| match i {
        Item::Struct(s) if s.ident == BLOCK => Some(s.fields.clone()),
        _ => None,
    });
    for f in types.iter().flatten() {
        let name = f.ident.as_ref().unwrap().to_string();
        if used.contains(&name) {
            let (id, ty, value) = (format_ident!("__const_{name}"), &f.ty, &constants[&name]);
            items.push(parse_quote!(const #id: #ty = #value;));
        }
    }
}
