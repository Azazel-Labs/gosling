//! Fields of an array of structs, sixteen (or eight, or four) structs at a time.
//!
//! A `simd for &p in ps` reads `p.x` as one scalar load and insert per lane, for each field. Fields
//! next to each other can come four at a time: load 128 bits of each struct and transpose. Stores
//! go the other way. This finds the runs of such calls Goose leaves in a row and replaces them.
//! What is read stays inside each struct, and only bytes the originals wrote are written.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, ToTokens};
use std::collections::HashMap;
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, Block, Expr, Item, Stmt, Type};

/// The packed size of every struct and scalar the generated code names.
pub(crate) struct Sizes(HashMap<String, Type>, HashMap<String, Vec<Type>>, HashMap<String, Vec<Type>>);

impl Sizes {
    pub(crate) fn new(items: &[Item], packed: impl Fn(&str) -> bool) -> Self {
        let (mut alias, mut structs, mut unions) = (HashMap::new(), HashMap::new(), HashMap::new());
        for i in items {
            match i {
                Item::Type(t) => drop(alias.insert(t.ident.to_string(), (*t.ty).clone())),
                Item::Struct(s) if packed(&s.ident.to_string()) => {
                    structs.insert(s.ident.to_string(), s.fields.iter().map(|f| f.ty.clone()).collect());
                }
                Item::Union(u) if packed(&u.ident.to_string()) => {
                    unions.insert(u.ident.to_string(), u.fields.named.iter().map(|f| f.ty.clone()).collect());
                }
                _ => {}
            }
        }
        Sizes(alias, structs, unions)
    }

    fn of(&self, t: &Type) -> Option<i64> {
        match t {
            Type::Ptr(_) => Some(8),
            Type::Array(a) => Some(self.of(&a.elem)? * int(&a.len)?),
            Type::Path(p) => {
                let n = p.path.segments.last()?.ident.to_string();
                Some(match n.as_str() {
                    "c_char" | "c_schar" | "c_uchar" | "i8" | "u8" | "bool" => 1,
                    "c_short" | "c_ushort" | "i16" | "u16" => 2,
                    "c_int" | "c_uint" | "c_float" | "i32" | "u32" | "f32" => 4,
                    "c_long" | "c_ulong" | "c_longlong" | "c_ulonglong" | "c_double" | "i64" | "u64" | "f64" => 8,
                    _ => {
                        if let Some(t) = self.0.get(&n) {
                            return self.of(t);
                        }
                        if let Some(f) = self.1.get(&n) {
                            return f.iter().map(|t| self.of(t)).sum();
                        }
                        return self.2.get(&n)?.iter().map(|t| self.of(t)).try_fold(0, |a, b| Some(a.max(b?)));
                    }
                })
            }
            _ => None,
        }
    }

    /// The value of an offset or a stride: a number, `size_of` something, or a sum of those.
    fn eval(&self, e: &Expr) -> Option<i64> {
        match e {
            Expr::Cast(c) => self.eval(&c.expr),
            Expr::Paren(p) => self.eval(&p.expr),
            Expr::Binary(b) => {
                let (x, y) = (self.eval(&b.left)?, self.eval(&b.right)?);
                match b.op {
                    syn::BinOp::Add(_) => Some(x + y),
                    syn::BinOp::Mul(_) => Some(x * y),
                    _ => None,
                }
            }
            Expr::Call(c) => {
                let Expr::Path(f) = &*c.func else { return None };
                let s = f.path.segments.last()?;
                let syn::PathArguments::AngleBracketed(a) = &s.arguments else { return None };
                match (s.ident == "size_of", a.args.first()?) {
                    (true, syn::GenericArgument::Type(t)) => self.of(t),
                    _ => None,
                }
            }
            e => int(e),
        }
    }
}

fn int(e: &Expr) -> Option<i64> {
    match e {
        Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(i), .. }) => i.base10_parse().ok(),
        Expr::Cast(c) => int(&c.expr),
        Expr::Paren(p) => int(&p.expr),
        _ => None,
    }
}

pub(crate) struct Strided<'a> {
    pub sizes: &'a Sizes,
    pub n: usize,
}

/// One field's access, of all lanes.
struct Access {
    width: usize,
    float: bool,
    /// Where: the array, the stride and the first index.
    p: Expr,
    stride: i64,
    index: Expr,
    offset: i64,
    /// The variable a load sets, as written, or the value a store stores.
    what: TokenStream,
}

impl Strided<'_> {
    fn access(&self, s: &Stmt, load: bool) -> Option<Access> {
        let (e, pat) = match s {
            Stmt::Local(l) if load => (&*l.init.as_ref()?.expr, Some(&l.pat)),
            Stmt::Expr(e, Some(_)) if !load => (e, None),
            _ => return None,
        };
        let Expr::Call(c) = e else { return None };
        let Expr::Path(f) = &*c.func else { return None };
        let name = f.path.get_ident()?.to_string();
        let (width, op) = name.strip_prefix("gs_x")?.split_once('_')?;
        let float = match op.strip_prefix(if load { "loadf_" } else { "storef_" })? {
            "f32_32" => true,
            "i32_32" | "u32_32" => false,
            _ => return None,
        };
        let a: Vec<&Expr> = c.args.iter().collect();
        let simple = |e: &Expr| matches!(e, Expr::Path(_));
        let mut p = a[0];
        while let Expr::Cast(c) = p {
            p = &c.expr;
        }
        if !simple(p) || !simple(a[3]) || (!load && !simple(a[4])) {
            return None;
        }
        Some(Access {
            width: width.parse().ok()?,
            float,
            p: p.clone(),
            stride: self.sizes.eval(a[1])?,
            index: a[3].clone(),
            offset: self.sizes.eval(a[2])?,
            what: match pat {
                Some(p) => p.to_token_stream(),
                None => a[4].to_token_stream(),
            },
        })
    }

    /// The accesses from `i` on that are to the same structs.
    fn run(&self, stmts: &[Stmt], i: usize, load: bool) -> Vec<Access> {
        let mut out: Vec<Access> = Vec::new();
        for s in &stmts[i..] {
            let Some(a) = self.access(s, load) else { break };
            if let Some(f) = out.first() {
                let same = f.width == a.width && f.stride == a.stride && f.p == a.p && f.index == a.index;
                // A field stored twice would have to keep its order.
                let twice = !load && out.iter().any(|o| (o.offset - a.offset).abs() < 4);
                if !same || twice {
                    break;
                }
            }
            out.push(a);
        }
        out
    }

    fn name(&mut self, what: &str) -> syn::Ident {
        self.n += 1;
        format_ident!("__{what}{}", self.n)
    }

    /// None if there is nothing to gain.
    fn loads(&mut self, run: &[Access], at: &dyn Fn(usize) -> Stmt) -> Option<Vec<Stmt>> {
        let (w, stride) = (run[0].width, run[0].stride);
        let mut todo: Vec<usize> = (0..run.len()).collect();
        todo.sort_by_key(|&i| run[i].offset);
        let mut value: Vec<Option<syn::Ident>> = vec![None; run.len()];
        let mut pre: Vec<Stmt> = Vec::new();
        let base = self.name("base");
        while let Some(&first) = todo.first() {
            let mut start = run[first].offset;
            // Back from the end of the struct, by whole words.
            while start + 16 > stride && start >= 4 {
                start -= 4;
            }
            let words = ((stride - start) / 4).min(4);
            let slot = |i: usize| {
                let d = run[i].offset - start;
                (d % 4 == 0 && (0..words * 4).contains(&d)).then_some((d / 4) as usize)
            };
            let hit: Vec<usize> = todo.iter().copied().filter(|&i| slot(i).is_some()).collect();
            if hit.len() < 2 || words < 3 || (words == 3 && w == 128) {
                todo.remove(0);
                continue;
            }
            todo.retain(|i| !hit.contains(i));
            let regs: Vec<_> = (0..4).map(|_| self.name("r")).collect();
            for (r, reg) in regs.iter().enumerate() {
                let part = |g: i64| {
                    let off = (r as i64 + 4 * g) * stride + start;
                    let p = quote!(#base.wrapping_offset(#off as isize) as *const f32);
                    match (words, w) {
                        (4, _) => quote!(_mm_loadu_ps(#p)),
                        (_, 512) => quote!(_mm_maskz_loadu_ps(7, #p)),
                        _ => quote!(_mm_maskload_ps(#p, _mm_setr_epi32(-1, -1, -1, 0))),
                    }
                };
                let (a, b) = (part(0), part(1));
                pre.push(match w {
                    128 => parse_quote!(let #reg = #a;),
                    256 => parse_quote!(let #reg = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(#a), #b);),
                    _ => {
                        let (c, d) = (part(2), part(3));
                        parse_quote!(let #reg = _mm512_insertf32x4::<3>(_mm512_insertf32x4::<2>(
                            _mm512_insertf32x4::<1>(_mm512_castps128_ps512(#a), #b), #c), #d);)
                    }
                });
            }
            let cols = self.transpose(w, &regs, &mut pre);
            for i in hit {
                value[i] = Some(cols[slot(i).unwrap()].clone());
            }
        }
        if value.iter().all(Option::is_none) {
            return None;
        }
        let (p, index) = (&run[0].p, &run[0].index);
        let mut out: Vec<Stmt> =
            vec![parse_quote!(let #base = (#p as *const u8).wrapping_offset((#index as isize).wrapping_mul(#stride as isize));)];
        out.extend(pre);
        for (i, a) in run.iter().enumerate() {
            let Some(v) = &value[i] else {
                out.push(at(i));
                continue;
            };
            let (what, v) = (&a.what, cast(w, a.float, true, quote!(#v)));
            out.push(syn::parse2(quote!({ let #what = #v; })).map(|b: Block| b.stmts[0].clone()).ok()?);
        }
        Some(out)
    }

    fn stores(&mut self, run: &[Access], at: &dyn Fn(usize) -> Stmt) -> Option<Vec<Stmt>> {
        let (w, stride) = (run[0].width, run[0].stride);
        let mut order: Vec<usize> = (0..run.len()).collect();
        order.sort_by_key(|&i| run[i].offset);
        let mut rest = Vec::new();
        let mut out: Vec<Stmt> = Vec::new();
        let base = self.name("base");
        let mut i = 0;
        while i < order.len() {
            let mut n = 1;
            while i + n < order.len() && run[order[i + n]].offset == run[order[i]].offset + 4 * n as i64 {
                n += 1;
            }
            let fields = &order[i..i + n];
            i += n;
            if n == 1 || (n == 3 && w == 128) {
                rest.extend(fields.iter().map(|&i| at(i)));
                continue;
            }
            // Fours, the last one overlapping the one before, which writes the same values again.
            let mut from = 0;
            while from < n {
                let len = n.min(4);
                let s = from.min(n - len);
                self.store(w, stride, &base, run, &fields[s..s + len], &mut out);
                from = s + len;
            }
        }
        if out.is_empty() {
            return None;
        }
        let (p, index) = (&run[0].p, &run[0].index);
        out.insert(0, parse_quote!(let #base = (#p as *mut u8).wrapping_offset((#index as isize).wrapping_mul(#stride as isize));));
        out.extend(rest);
        Some(out)
    }

    fn store(&mut self, w: usize, stride: i64, base: &syn::Ident, run: &[Access], fields: &[usize], out: &mut Vec<Stmt>) {
        let start = run[fields[0]].offset;
        let cols: Vec<_> = (0..4).map(|_| self.name("c")).collect();
        for (k, c) in cols.iter().enumerate() {
            let v = match fields.get(k) {
                Some(&i) => {
                    let v = &run[i].what;
                    cast(w, run[i].float, false, quote!(#v))
                }
                None => op(w, "setzero_ps", quote!()),
            };
            out.push(parse_quote!(let #c = #v;));
        }
        let four = fields.len() > 2;
        let regs = if four {
            self.transpose(w, &cols, out)
        } else {
            let (a, b) = (&cols[0], &cols[1]);
            let (lo, hi) = (self.name("r"), self.name("r"));
            let (l, h) = (op(w, "unpacklo_ps", quote!(#a, #b)), op(w, "unpackhi_ps", quote!(#a, #b)));
            out.push(parse_quote!(let #lo = #l;));
            out.push(parse_quote!(let #hi = #h;));
            vec![lo, hi]
        };
        for g in 0..w as i64 / 128 {
            for (r, reg) in regs.iter().enumerate() {
                let q = match w {
                    128 => quote!(#reg),
                    256 if g == 0 => quote!(_mm256_castps256_ps128(#reg)),
                    256 => quote!(_mm256_extractf128_ps::<1>(#reg)),
                    _ if g == 0 => quote!(_mm512_castps512_ps128(#reg)),
                    _ => {
                        let g = g as i32;
                        quote!(_mm512_extractf32x4_ps::<#g>(#reg))
                    }
                };
                let to = |lane: i64| {
                    let off = lane * stride + start;
                    quote!(#base.wrapping_offset(#off as isize))
                };
                if four {
                    let p = to(4 * g + r as i64);
                    out.push(match (fields.len(), w) {
                        (4, _) => parse_quote!(_mm_storeu_ps(#p as *mut f32, #q);),
                        (_, 512) => parse_quote!(_mm_mask_storeu_ps(#p as *mut f32, 7, #q);),
                        _ => parse_quote!({
                            (#p as *mut f64).write_unaligned(_mm_cvtsd_f64(_mm_castps_pd(#q)));
                            (#p as *mut f32).wrapping_add(2).write_unaligned(_mm_cvtss_f32(_mm_movehl_ps(#q, #q)));
                        }),
                    });
                } else {
                    let (p0, p1) = (to(4 * g + 2 * r as i64), to(4 * g + 2 * r as i64 + 1));
                    out.push(parse_quote!((#p0 as *mut f64).write_unaligned(_mm_cvtsd_f64(_mm_castps_pd(#q)));));
                    out.push(parse_quote!((#p1 as *mut f64).write_unaligned(_mm_cvtsd_f64(_mm_castps_pd(_mm_movehl_ps(#q, #q))));));
                }
            }
        }
    }

    /// Four rows of four in each 128 bits, to four columns; and back, being its own inverse.
    fn transpose(&mut self, w: usize, r: &[syn::Ident], out: &mut Vec<Stmt>) -> Vec<syn::Ident> {
        let mut t = Vec::new();
        for (f, a, b) in [("unpacklo_ps", 0, 1), ("unpackhi_ps", 0, 1), ("unpacklo_ps", 2, 3), ("unpackhi_ps", 2, 3)] {
            let (n, a, b) = (self.name("t"), &r[a], &r[b]);
            let e = op(w, f, quote!(#a, #b));
            let e = op(w, "castps_pd", quote!(#e));
            out.push(parse_quote!(let #n = #e;));
            t.push(n);
        }
        let mut c = Vec::new();
        for (f, a, b) in [("unpacklo_pd", 0, 2), ("unpackhi_pd", 0, 2), ("unpacklo_pd", 1, 3), ("unpackhi_pd", 1, 3)] {
            let (n, a, b) = (self.name("c"), &t[a], &t[b]);
            let e = op(w, f, quote!(#a, #b));
            let e = op(w, "castpd_ps", quote!(#e));
            out.push(parse_quote!(let #n = #e;));
            c.push(n);
        }
        c
    }

    fn rewrite(&mut self, b: &mut Block) {
        let mut out = Vec::with_capacity(b.stmts.len());
        let mut i = 0;
        while i < b.stmts.len() {
            let load = matches!(b.stmts[i], Stmt::Local(_));
            let run = self.run(&b.stmts, i, load);
            if run.len() > 1 {
                let at = |k: usize| b.stmts[i + k].clone();
                let new = if load { self.loads(&run, &at) } else { self.stores(&run, &at) };
                if let Some(new) = new {
                    out.extend(new);
                    i += run.len();
                    continue;
                }
            }
            out.push(b.stmts[i].clone());
            i += 1;
        }
        b.stmts = out;
    }
}

fn op(w: usize, f: &str, args: TokenStream) -> TokenStream {
    let f = match w {
        128 => format_ident!("_mm_{f}"),
        _ => format_ident!("_mm{w}_{f}"),
    };
    quote!(#f(#args))
}

/// Between a float vector and the type Goose has for the field.
fn cast(w: usize, float: bool, from_float: bool, v: TokenStream) -> TokenStream {
    let si = if w == 512 { "si512".to_string() } else { format!("si{w}") };
    match (float, from_float) {
        (true, _) => v,
        (_, true) => op(w, &format!("castps_{si}"), v),
        (_, false) => op(w, &format!("cast{si}_ps"), v),
    }
}

impl VisitMut for Strided<'_> {
    fn visit_block_mut(&mut self, b: &mut Block) {
        self.rewrite(b);
        visit_mut::visit_block_mut(self, b);
    }
}
