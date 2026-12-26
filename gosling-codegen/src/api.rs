//! The safe Rust functions in front of `export fn`s.

use crate::lower::Raw;
use crate::{err, Error, Goose, Input, Result};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

struct Export {
    symbol: String,
    name: String,
    params: Vec<(String, String)>,
    ret: Option<String>,
}

type Fields = Vec<(String, String)>;

enum Type {
    Struct(Fields),
    Enum(Vec<(String, Fields)>),
}
type Types = BTreeMap<String, Type>;

/// The element type of a result Goose cannot give to C, but can to a Rust `Vec`: a slice, or an
/// array whose length is not part of its type.
fn array_result(ret: &str) -> Option<&str> {
    if ret == "const u8[:]" {
        return None; // Goose has a way of its own for this one.
    }
    let t = ret.strip_prefix("const ").unwrap_or(ret);
    let (el, size) = t.strip_suffix(']')?.rsplit_once('[')?;
    (!size.trim().is_empty() && size.trim().parse::<usize>().is_err()).then(|| el.trim())
}

fn is_name(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// What is behind an optional, `T?`: a nullable reference to Goose, to a value or to a slice.
struct Optional<'a> {
    el: &'a str,
    slice: bool,
    /// Goose only reads it.
    konst: bool,
}

fn optional(t: &str) -> Option<Optional<'_>> {
    let t = t.strip_suffix('?')?.trim();
    let (konst, t) = t.strip_prefix("const ").map_or((false, t), |t| (true, t.trim()));
    let inner = t.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(t).trim();
    let Some(el) = inner.strip_suffix("[:]") else { return Some(Optional { el: inner, slice: false, konst }) };
    // `const` before the parenthesis is about the reference, inside it about the elements.
    let el = el.trim();
    Some(match el.strip_prefix("const ") {
        Some(el) => Optional { el: el.trim(), slice: true, konst: true },
        None => Optional { el, slice: true, konst },
    })
}

/// A name, or fixed arrays of one.
fn is_simple(t: &str) -> bool {
    fixed(t).map_or_else(|| is_name(t), |(e, _)| is_simple(e))
}

/// Gives every `export fn` with something in its signature that Goose does not let C see a shim, in
/// Goose, which goes by things it does. An array result goes to Rust while it is still where Goose
/// built it. An optional comes as a slice of one or none, or as a slice and whether there is one.
/// None if there are none. Lines and columns stay put.
pub(crate) fn prepare(source: &str, goose: &Goose) -> Option<String> {
    // Where this does not parse, compiling it will say why.
    let doc = goose.doc(None).ok()?;
    let (mut out, mut shims, mut sinks) = (source.to_string(), String::new(), Vec::<String>::new());
    for e in doc.lines().filter_map(parse_export) {
        // What the result goes to, if it cannot be returned.
        let ret = e.ret.as_deref().unwrap_or("");
        let sink = match optional(ret) {
            Some(o) if o.slice => Some(format!("const {}[:]", o.el)),
            Some(o) => Some(format!("const {}&", o.el)),
            None => array_result(ret).filter(|el| is_simple(el)).map(|el| format!("const {el}[:]")),
        };
        if sink.is_none() && e.params.iter().all(|p| optional(&p.1).is_none()) {
            continue;
        }
        let Some((a, b)) = find_export(&out, &e.name) else { continue };
        out.replace_range(a..b, &" ".repeat(b - a));
        let (mut params, mut body, mut args) = (vec![], String::new(), vec![]);
        for (i, (_, t)) in e.params.iter().enumerate() {
            let Some(o) = optional(t) else {
                params.push(format!("p{i}: {t}"));
                args.push(format!("p{i}"));
                continue;
            };
            let (c, el) = (if o.konst { "const " } else { "" }, o.el);
            params.push(format!("p{i}: {c}{el}[:]"));
            args.push(format!("o{i}"));
            body += &if o.slice {
                params.push(format!("h{i}: bool"));
                format!("var o{i}: {c}({c}{el}[:])? = null; if h{i} {{ o{i} .= &p{i}; }} ")
            } else {
                format!("var o{i}: {c}{el}? = null; if p{i}.len > 0 {{ o{i} .= &p{i}[0]; }} ")
            };
        }
        let call = format!("{}({})", e.name, args.join(", "));
        let (ret, end) = match sink {
            Some(s) => {
                let k = sinks.iter().position(|x| *x == s).unwrap_or_else(|| {
                    sinks.push(s);
                    sinks.len() - 1
                });
                (String::new(), match optional(ret) {
                    Some(_) => format!("let r .= {call}; if r {{ gosling_sink_{k}(r); }}"),
                    None => format!("let r = {call}; gosling_sink_{k}(r);"),
                })
            }
            None if ret.is_empty() => (String::new(), format!("{call};")),
            None => (format!(" -> {ret}"), format!("return {call};")),
        };
        shims += &format!("export fn gosling_ret_{}({}){ret} {{ {body}{end} }}\n", e.name, params.join(", "));
    }
    if shims.is_empty() {
        return None;
    }
    for (k, t) in sinks.iter().enumerate() {
        shims += &format!("extern fn gosling_sink_{k}(p: {t});\n");
    }
    Some(format!("{}\n{shims}", out.trim_end()))
}

/// The bytes of `export`, and of the C name that may follow, before `fn name`. All ASCII but
/// perhaps the C name, which is then replaced by as many spaces as it has bytes.
fn find_export(s: &str, name: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i < b.len() {
        if s[i..].starts_with("//") {
            i += s[i..].find('\n')?;
        } else if s[i..].starts_with("/*") {
            i += s[i..].find("*/")? + 2;
        } else if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            i += 1;
            while i < b.len() && b[i] != q {
                i += 1 + (b[i] == b'\\') as usize;
            }
            i += 1;
        } else if s[i..].starts_with("export") && (i == 0 || !word(b[i - 1])) {
            let rest = s[i + 6..].trim_start();
            let rest = match rest.strip_prefix('"') {
                Some(q) => q.split_once('"')?.1.trim_start(),
                None => rest,
            };
            // Past `simd`, `checkfree` and the like.
            let decl = &rest[..rest.find(['(', '{', ';']).unwrap_or(rest.len())];
            let mut words = decl.split_whitespace().skip_while(|w| *w != "fn").skip(1);
            if words.next() == Some(name) {
                return Some((i, s.len() - rest.len()));
            }
            i += 6;
        } else {
            i += 1;
            while !s.is_char_boundary(i) {
                i += 1;
            }
        }
    }
    None
}

pub(crate) fn assemble(raw: Raw, goose: &Goose, input: &Input) -> Result<String> {
    let doc = goose.doc(None)?;
    let mut exports: Vec<Export> = doc.lines().filter_map(parse_export).collect();
    // `prepare` took the `export` from functions it gave a shim.
    let shims: Vec<String> =
        exports.iter().filter_map(|e| e.name.strip_prefix("gosling_ret_").map(String::from)).collect();
    exports.extend(
        doc.lines()
            .filter(|l| !l.starts_with("export ") && !l.starts_with("extern "))
            .filter_map(|l| parse_export(&format!("export {l}")))
            .filter(|e| shims.contains(&e.name)),
    );
    let rt: syn::Path = syn::parse_str(&input.rt).unwrap();
    let mut structs = BTreeMap::new();
    let mut fns = TokenStream::new();
    // An executable's exports are not in its C.
    for e in exports.iter().filter(|_| !input.main) {
        if e.name.starts_with("gosling_ret_") {
            continue;
        }
        fns.extend(wrapper(e, &exports, &raw, goose, &mut structs, &rt, input.object.is_some()).map_err(|m| match m {
            Error::Other(m) => Error::Other(format!("gosling: export fn {}: {m}", e.name)),
            m => m,
        })?);
    }
    let object = input.object.as_deref().map(ident);
    if input.main {
        fns.extend(match &object {
            None => quote! {
                /// Runs the Goose program's `main`, once per thread.
                pub fn main() { raw::__Call::enter().leave() }
            },
            Some(_) => quote! {
                /// Runs the Goose program's `main`, once.
                pub fn main(&mut self) { raw::__Call::enter(&mut self.0).leave() }
            },
        });
    }
    if let Some(name) = &object {
        if exports.iter().any(|e| e.name == "new") {
            return err(format!("gosling: export fn new: `{name}` has a `new` already; give it another name"));
        }
        if structs.contains_key(&name.to_string()) {
            return err(format!("gosling: `{name}` is the name of a type in the Goose too; give one of them another"));
        }
        fns = quote! {
            /// A Goose program with its own globals and memory. A failure in it is a panic, after which
            /// it is as new.
            pub struct #name(::std::boxed::Box<raw::__State>);
            #[allow(clippy::all, unused, non_snake_case)]
            impl #name {
                /// The program starts, and its globals get their values, at the first call.
                pub fn new() -> Self { #name(::std::boxed::Box::new(raw::__State::new())) }
                #fns
            }
            impl ::core::default::Default for #name {
                fn default() -> Self { Self::new() }
            }
            impl ::core::fmt::Debug for #name {
                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    f.debug_struct(::core::stringify!(#name)).finish_non_exhaustive()
                }
            }
        };
    }
    let mut types = TokenStream::new();
    for (name, s) in &structs {
        types.extend(type_def(name, s, &structs, &rt)?);
    }
    let mut items = raw.items;
    if input.main {
        // A program built as an executable: `goose_init` is what its C `main` would have done.
        items.extend(main_init(&items.to_string())?);
    }
    let mut elsewhere = raw.elsewhere;
    for (_, e) in elsewhere.iter_mut().filter(|_| input.main) {
        e.extend(main_init(&e.to_string())?);
    }
    let allow = quote!(#[allow(warnings, arithmetic_overflow, unconditional_panic, overflowing_literals, unconditional_recursion, clippy::all, clippy::pedantic, clippy::nursery, clippy::restriction)]);
    let when = if elsewhere.is_empty() { quote!() } else { quote!(#[cfg(target_arch = "x86_64")]) };
    let others = elsewhere.iter().map(|(cfg, e)| quote! {
        #[cfg(#cfg)]
        #allow
        mod raw {
            use #rt as __rt;
            #e
        }
    });
    let file = quote! {
        #when
        #allow
        mod raw {
            use #rt as __rt;
            #items
        }
        #(#others)*
        #types
        #fns
    };
    let file = syn::parse2::<syn::File>(file).or_else(|e| err(format!("gosling: internal error: {e}")))?;
    Ok(prettyplease::unparse(&file))
}

fn main_init(items: &str) -> Result<TokenStream> {
    if items.contains("fn goose_init") {
        return Ok(quote!());
    }
    if !items.contains("fn main_0") {
        return err("gosling: the generated program has no main");
    }
    Ok(quote! {
        unsafe fn goose_init(argc: ::core::ffi::c_int, argv: *mut *mut ::core::ffi::c_char) {
            main_0(argc, argv);
            *gs_entry_state() = 1;
        }
    })
}

/// Splits at commas outside any brackets.
fn split(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if !s[start..].trim().is_empty() {
        out.push(s[start..].trim());
    }
    out
}

fn parse_export(line: &str) -> Option<Export> {
    let mut l = line.trim().strip_prefix("export ")?.trim();
    let mut symbol = None;
    if let Some(q) = l.strip_prefix('"') {
        let (s, rest) = q.split_once('"')?;
        symbol = Some(s.to_string());
        l = rest.trim();
    }
    let l = &l[l.find("fn ")? + 3..];
    let open = l.find('(')?;
    let name = l[..open].trim().to_string();
    let mut depth = 0;
    let close = l.char_indices().find(|(_, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth == 0 && *c == ')'
    })?.0;
    let params = split(&l[open + 1..close])
        .into_iter()
        .filter_map(|p| p.split_once(':'))
        .map(|(n, t)| (n.trim().to_string(), t.trim().to_string()))
        .collect();
    let ret = l[close + 1..].trim().strip_prefix("->").map(|t| t.trim().to_string());
    Some(Export { symbol: symbol.unwrap_or_else(|| name.clone()), name, params, ret })
}

fn scalar(t: &str) -> bool {
    matches!(t, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "f32" | "f64" | "bool")
}

/// The Rust spelling of a flat Goose type, all of whose Rust values are valid Goose ones. A
/// range-typed integer or a link is not: Goose trusts those without checking.
fn flat(t: &str, goose: &Goose, types: &mut Types) -> Result<TokenStream> {
    let t = t.trim();
    if scalar(t) {
        let i = format_ident!("{t}");
        return Ok(quote!(#i));
    }
    if let Some((e, n)) = fixed(t) {
        let e = flat(e, goose, types)?;
        return Ok(quote!([#e; #n]));
    }
    if is_name(t) {
        if !types.contains_key(t) {
            if let Some(d) = parse_type(t, &goose.doc(Some(t)).unwrap_or_default()) {
                let fields: Vec<&Fields> = match &d {
                    Type::Struct(f) => vec![f],
                    Type::Enum(vs) if vs.len() > 256 => return err(format!("enum `{t}` has more than 256 cases")),
                    Type::Enum(vs) => vs.iter().map(|v| &v.1).collect(),
                };
                for (_, ft) in fields.into_iter().flatten() {
                    flat(ft, goose, types)?;
                }
                types.insert(t.to_string(), d);
            }
        }
        if types.contains_key(t) {
            let i = ident(t);
            return Ok(quote!(#i));
        }
    }
    err(format!(
        "type `{t}` cannot cross into safe Rust. Use numbers, bool, fixed arrays, structs and enums of \
         them; slices T[:], references T& and optionals T? of those, const or not; or an array result"
    ))
}

fn fixed(t: &str) -> Option<(&str, usize)> {
    let (e, n) = t.strip_suffix(']')?.rsplit_once('[')?;
    Some((e.trim(), n.trim().parse().ok()?))
}

fn ident(s: &str) -> syn::Ident {
    syn::parse_str(s).unwrap_or_else(|_| syn::Ident::new_raw(s, proc_macro2::Span::call_site()))
}

/// Reads what `goose doc file Name` prints of a struct or enum.
fn parse_type(name: &str, doc: &str) -> Option<Type> {
    let field = |l: &str| {
        let (n, t) = l.trim().split_once(':')?;
        Some((n.trim().to_string(), t.split(" = ").next()?.trim().to_string()))
    };
    let mut lines = doc.lines().skip(1);
    let head = lines.next()?.trim();
    let body = lines.take_while(|l| l.starts_with(' '));
    if head == format!("struct {name}") {
        return Some(Type::Struct(body.filter_map(field).collect()));
    }
    if head != format!("enum {name}") {
        return None;
    }
    let mut cases: Vec<(String, Fields)> = Vec::new();
    for l in body {
        let deep = l.starts_with("        ");
        match l.trim() {
            "}" => {}
            f if deep => cases.last_mut()?.1.push(field(f)?),
            c => cases.push((c.trim_end_matches('{').trim().to_string(), vec![])),
        }
    }
    cases.iter().all(|c| is_name(&c.0)).then_some(Type::Enum(cases))
}

struct Layout {
    size: usize,
    align: usize,
    /// Goose's packed layout is also the one C and Rust's repr(C) give.
    natural: bool,
    /// The Rust type has the same bytes.
    plain: bool,
    /// Whether the Rust type can derive Default.
    default: bool,
}

fn layout(t: &str, types: &Types) -> Layout {
    let of = |n| Layout { size: n, align: n, natural: true, plain: true, default: true };
    match t {
        "i8" | "u8" | "bool" => return of(1),
        "i16" | "u16" => return of(2),
        "i32" | "u32" | "f32" => return of(4),
        "i64" | "u64" | "f64" => return of(8),
        _ => {}
    }
    if let Some((e, n)) = fixed(t) {
        let l = layout(e, types);
        return Layout { size: l.size * n, default: l.default && n <= 32, ..l };
    }
    match &types[t] {
        Type::Struct(f) => fields_layout(f, types),
        Type::Enum(vs) => {
            let payload = vs.iter().map(|v| fields_layout(&v.1, types).size).max().unwrap_or(0);
            let unit = vs.iter().all(|v| v.1.is_empty());
            Layout { size: 1 + payload, align: 1, natural: unit, plain: unit, default: false }
        }
    }
}

fn fields_layout(fields: &Fields, types: &Types) -> Layout {
    let mut r = Layout { size: 0, align: 1, natural: true, plain: true, default: true };
    for (_, t) in fields {
        let f = layout(t, types);
        r.natural &= f.natural && r.size % f.align == 0;
        r.plain &= f.plain;
        r.default &= f.default;
        r.size += f.size;
        r.align = r.align.max(f.align);
    }
    r.natural &= r.size % r.align == 0;
    r
}

fn rust_type(t: &str) -> TokenStream {
    match fixed(t) {
        Some((e, n)) => {
            let e = rust_type(e);
            quote!([#e; #n])
        }
        None => {
            let i = ident(t);
            quote!(#i)
        }
    }
}

/// Field declarations, and the code to read and write them one by one from `at` on.
fn fields_code(fields: &Fields, mut at: usize, types: &Types, rt: &syn::Path) -> (TokenStream, TokenStream, TokenStream) {
    let (mut decl, mut get, mut put) = (TokenStream::new(), TokenStream::new(), TokenStream::new());
    for (n, t) in fields {
        let (n, ty) = (ident(n), rust_type(t));
        decl.extend(quote!(#n: #ty,));
        get.extend(quote!(#n: <#ty as #rt::Value>::get(__p.add(#at)),));
        put.extend(quote!(<#ty as #rt::Value>::put(#n, __p.add(#at));));
        at += layout(t, types).size;
    }
    (decl, get, put)
}

fn type_def(name: &str, t: &Type, types: &Types, rt: &syn::Path) -> Result<TokenStream> {
    let id = ident(name);
    let l = layout(name, types);
    let (size, plain) = (l.size, l.plain);
    let default = if l.default { quote!(, Default) } else { quote!() };
    let derive = quote!(#[derive(Clone, Copy, Debug, PartialEq #default)]);
    let same = quote! {
        const _: () = ::core::assert!(::core::mem::size_of::<#id>() == #size);
        unsafe impl #rt::Value for #id {
            const SIZE: usize = #size;
            const PLAIN: bool = #plain;
        }
    };
    Ok(match t {
        Type::Struct(fields) => {
            let (decl, get, put) = fields_code(fields, 0, types, rt);
            let decl: syn::FieldsNamed = syn::parse2(quote!({ #decl })).or_else(|e| err(format!("gosling: {e}")))?;
            let decl = decl.named.iter();
            let names: Vec<_> = fields.iter().map(|f| ident(&f.0)).collect();
            if plain {
                let repr = if l.natural { quote!(#[repr(C)]) } else { quote!(#[repr(C, packed)]) };
                quote! { #repr #derive pub struct #id { #(pub #decl,)* } #same }
            } else {
                quote! {
                    #derive
                    pub struct #id { #(pub #decl,)* }
                    unsafe impl #rt::Value for #id {
                        const SIZE: usize = #size;
                        const PLAIN: bool = false;
                        unsafe fn get(__p: *const u8) -> Self { unsafe { #id { #get } } }
                        unsafe fn put(self, __p: *mut u8) {
                            let #id { #(#names,)* } = self;
                            unsafe { #put }
                        }
                    }
                }
            }
        }
        Type::Enum(cases) if plain => {
            let cases = cases.iter().map(|c| ident(&c.0));
            // Goose numbers the cases of an enum from 0 in a byte, and so does this.
            quote! {
                #[repr(u8)]
                #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
                pub enum #id { #(#cases,)* }
                #same
            }
        }
        Type::Enum(cases) => {
            let (mut decls, mut gets, mut puts) = (TokenStream::new(), TokenStream::new(), TokenStream::new());
            for (tag, (case, fields)) in cases.iter().enumerate() {
                let (case, tag) = (ident(case), tag as u8);
                let (decl, get, put) = fields_code(fields, 1, types, rt);
                if fields.is_empty() {
                    decls.extend(quote!(#case,));
                    gets.extend(quote!(#tag => #id::#case,));
                    puts.extend(quote!(#id::#case => *__p = #tag,));
                } else {
                    let names = fields.iter().map(|f| ident(&f.0));
                    decls.extend(quote!(#case { #decl },));
                    gets.extend(quote!(#tag => #id::#case { #get },));
                    puts.extend(quote!(#id::#case { #(#names,)* } => { *__p = #tag; #put }));
                }
            }
            quote! {
                #derive
                pub enum #id { #decls }
                unsafe impl #rt::Value for #id {
                    const SIZE: usize = #size;
                    const PLAIN: bool = false;
                    unsafe fn get(__p: *const u8) -> Self {
                        unsafe { match *__p { #gets _ => ::core::unreachable!() } }
                    }
                    unsafe fn put(self, __p: *mut u8) { unsafe { match self { #puts } } }
                }
            }
        }
    })
}

fn wrapper(
    e: &Export,
    all: &[Export],
    raw: &Raw,
    goose: &Goose,
    types: &mut Types,
    rt: &syn::Path,
    object: bool,
) -> Result<TokenStream> {
    // `e` may have been stripped of its `export` in favour of a shim: see `prepare`.
    let shim = all.iter().find(|s| s.name.strip_prefix("gosling_ret_") == Some(&e.name));
    let Some(sig) = raw.exports.get(&shim.unwrap_or(e).symbol) else {
        return err("not found in the generated code");
    };
    let raw_name = &sig.ident;
    let raw_types: Vec<_> = sig
        .inputs
        .iter()
        .map(|a| match a {
            syn::FnArg::Typed(t) => (*t.ty).clone(),
            _ => unreachable!(),
        })
        .collect();
    let name = ident(&e.name);
    let (mut params, mut args) = (TokenStream::new(), TokenStream::new());
    let (mut pre, mut post) = (TokenStream::new(), TokenStream::new());
    let mut raw_types = raw_types.iter();
    for (i, (n, t)) in e.params.iter().enumerate() {
        let id = format_ident!("__a{i}");
        let shown: syn::Ident = syn::parse_str(n).unwrap_or_else(|_| id.clone());
        let option = optional(t);
        // `distinct` asks that nothing else overlaps, which `&mut` promises.
        let t = t.strip_prefix("distinct ").unwrap_or(t);
        let (konst, t) = match t.strip_prefix("const ") {
            Some(t) => (true, t.trim()),
            None => (false, t),
        };
        let rty = raw_types.next();
        let (slice, el) = match (t.strip_suffix("[:]"), t.strip_suffix('&')) {
            _ if option.is_some() => (true, option.as_ref().unwrap().el),
            (Some(el), _) => (true, el),
            (_, Some(el)) => (false, el),
            _ => {
                let ty = flat(t, goose, types)?;
                params.extend(quote!(#shown: #ty,));
                pre.extend(quote!(let #id = #shown;));
                args.extend(if scalar(t) { quote!(#id as _,) } else { quote!(#rt::to_raw(#id),) });
                continue;
            }
        };
        let ty = flat(el, goose, types)?;
        let mut has = None;
        // A reference is a slice of one.
        let len = format_ident!("__n{i}");
        let konst = option.as_ref().map_or(konst, |o| o.konst);
        let view = match (slice, konst) {
            _ if option.as_ref().is_some_and(|o| o.slice) => {
                let m = if konst { quote!() } else { quote!(mut) };
                params.extend(quote!(#shown: ::core::option::Option<&#m [#ty]>,));
                has = Some(format_ident!("__h{i}"));
                let has = has.as_ref();
                pre.extend(quote!(let #has = #shown.is_some();));
                quote!(#shown.unwrap_or(&#m []))
            }
            // An optional value: a slice of one, or of none.
            _ if option.is_some() && konst => {
                params.extend(quote!(#shown: ::core::option::Option<#ty>,));
                quote!(#shown.as_slice())
            }
            _ if option.is_some() => {
                params.extend(quote!(#shown: ::core::option::Option<&mut #ty>,));
                quote!(match #shown { Some(x) => ::core::slice::from_mut(x), None => &mut [] })
            }
            (true, true) if el == "u8" => {
                params.extend(quote!(#shown: impl ::core::convert::AsRef<[u8]>,));
                quote!(#shown.as_ref())
            }
            (true, true) => {
                params.extend(quote!(#shown: &[#ty],));
                quote!(#shown)
            }
            (true, false) => {
                params.extend(quote!(#shown: &mut [#ty],));
                quote!(#shown)
            }
            (false, true) => {
                params.extend(quote!(#shown: &#ty,));
                quote!(::core::slice::from_ref(#shown))
            }
            (false, false) => {
                params.extend(quote!(#shown: &mut #ty,));
                quote!(::core::slice::from_mut(#shown))
            }
        };
        pre.extend(quote!(let #id = #view; let #len = #id.len() as i64;));
        if konst {
            pre.extend(quote!(let #id = #rt::In::new(#id);));
        } else {
            pre.extend(quote!(let mut #id = #rt::InOut::new(#id);));
            post.extend(quote!(#id.back();));
        }
        // Slice types are raw `sl_X` structs, in `raw` like everything `c` wrote.
        args.extend(if slice {
            quote!(raw::#rty { data: #id.ptr() as *mut _, len: #len },)
        } else {
            quote!(#id.ptr() as _,)
        });
        if has.is_some() {
            raw_types.next();
            args.extend(quote!(#has as _,));
        }
    }
    let (ret, call) = match e.ret.as_deref() {
        None => (quote!(), quote!(raw::#raw_name(#args);)),
        Some("const u8[:]") if object => (
            quote!(-> #rt::View<'_, u8>),
            quote! {
                let mut __len = 0i64;
                let __p = raw::#raw_name(#args &mut __len);
                let __r = #rt::View::<u8>::new(__p as *const u8, __len, raw::__memory());
            },
        ),
        Some("const u8[:]") => (
            quote!(-> ::std::vec::Vec<u8>),
            quote! {
                let mut __len = 0i64;
                let __p = raw::#raw_name(#args &mut __len);
                let __r = if __len == 0 { ::std::vec::Vec::new() } else {
                    ::core::slice::from_raw_parts(__p, __len as usize).to_vec()
                };
            },
        ),
        Some(t) if shim.is_some() && (optional(t).is_some() || array_result(t).is_some()) => {
            let option = optional(t);
            let ty = flat(option.as_ref().map_or_else(|| array_result(t).unwrap(), |o| o.el), goose, types)?;
            if object && option.as_ref().is_none_or(|o| o.slice) {
                // None if the sink is not called.
                let (ret, r) = match option {
                    None => (quote!(#rt::View<'_, #ty>), quote!(__r.1.unwrap())),
                    Some(_) => (quote!(::core::option::Option<#rt::View<'_, #ty>>), quote!(__r.1)),
                };
                (
                    quote!(-> #ret),
                    quote! {
                        let mut __r = #rt::Place::<#ty>(raw::__memory(), None);
                        *raw::__sink() = (&raw mut __r as *mut ::core::ffi::c_void, #rt::fill_view::<#ty>);
                        raw::#raw_name(#args);
                        let __r = #r;
                    },
                )
            } else {
            let (ty, new, fill) = match option {
                None => (quote!(::std::vec::Vec<#ty>), quote!(::std::vec::Vec::new()), quote!(fill::<#ty>)),
                Some(o) if o.slice => {
                    (quote!(::core::option::Option<::std::vec::Vec<#ty>>), quote!(None), quote!(fill_some::<#ty>))
                }
                Some(_) => (quote!(::core::option::Option<#ty>), quote!(None), quote!(fill_one::<#ty>)),
            };
            (
                quote!(-> #ty),
                quote! {
                    let mut __r: #ty = #new;
                    *raw::__sink() = (&raw mut __r as *mut ::core::ffi::c_void, #rt::#fill);
                    raw::#raw_name(#args);
                },
            )
            }
        }
        Some(t) => {
            let ty = flat(t, goose, types)?;
            let conv = match t {
                "bool" => quote!(__r as u8 != 0),
                t if scalar(t) => quote!(__r as #ty),
                _ => quote!(#rt::from_raw::<#ty, _>(__r)),
            };
            (quote!(-> #ty), quote!(let __r = raw::#raw_name(#args); let __r = #conv;))
        }
    };
    let result = if e.ret.is_some() { quote!(__r) } else { quote!() };
    let params_doc: Vec<_> = e.params.iter().map(|(n, t)| format!("{n}: {t}")).collect();
    let ret_doc = e.ret.as_ref().map_or(String::new(), |r| format!(" -> {r}"));
    let (this, state) = if object { (quote!(&mut self,), quote!(&mut self.0)) } else { (quote!(), quote!()) };
    let doc = format!("Goose: `{}({}){ret_doc}`", e.name, params_doc.join(", "));
    Ok(quote! {
        #[doc = #doc]
        #[inline]
        #[allow(clippy::all, unused, non_snake_case)]
        pub fn #name(#this #params) #ret {
            #pre
            let __call = raw::__Call::enter(#state);
            unsafe {
                #call
                __call.leave();
                #post
                #result
            }
        }
    })
}
