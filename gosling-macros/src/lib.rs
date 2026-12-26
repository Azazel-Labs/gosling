use gosling_codegen::{cache_dir, expand, fingerprint, Diag, Error, Input};
use proc_macro::{Span, TokenStream, TokenTree};
use quote::{format_ident, quote, quote_spanned};
use std::path::{Path, PathBuf};

/// Compiles the Goose in its body and puts its `export fn`s in scope as safe Rust functions.
#[proc_macro]
pub fn goose(input: TokenStream) -> TokenStream {
    let mut tokens: Vec<TokenTree> = input.into_iter().collect();
    let object = object(&tokens, ';');
    let start = object.as_ref().map(|o| tokens[o.tokens - 1].span());
    tokens.drain(..object.as_ref().map_or(0, |o| o.tokens));
    if let (Some(at), true) = (start, tokens.is_empty()) {
        return error(at, "the Goose for it to run goes after this");
    }
    let Some(first) = tokens.first().map(|t| t.span()) else {
        return TokenStream::new();
    };
    let last = tokens.last().unwrap().span();
    let input = Input {
        source: source(&tokens, first, last),
        display: first.file().replace('\\', "/"),
        path: None,
        rt: "::gosling::__rt".into(),
        main: false,
        object: object.as_ref().map(|o| o.name.to_string()),
        defines: vec![],
    };
    finish(input, object, |d| locate(&tokens, d).unwrap_or(first))
}

/// The same for a `.goose` file, named relative to the crate's root. It may import its neighbours.
#[proc_macro]
pub fn goose_file(input: TokenStream) -> TokenStream {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let object = object(&tokens, '=');
    let lit = match tokens.into_iter().nth(object.as_ref().map_or(0, |o| o.tokens)) {
        Some(TokenTree::Literal(l)) => l,
        _ => return error(Span::call_site(), "goose_file! takes the path of a .goose file, as a string, after `pub struct Name =` if it is to be an object"),
    };
    let text = lit.to_string();
    let rel = text.trim_matches('"');
    let path = root().join(rel);
    let source = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => return error(lit.span(), &format!("cannot read {}: {e}", path.display())),
    };
    let input = Input { source, display: rel.into(), path: Some(path), rt: "::gosling::__rt".into(), main: false, object: object.as_ref().map(|o| o.name.to_string()), defines: vec![] };
    finish(input, object, |_| lit.span())
}

/// `pub struct Name` in front of the Goose, which has no such thing: what it exports is to be methods of
/// this type.
struct Object {
    /// Attributes and visibility.
    before: proc_macro2::TokenStream,
    name: proc_macro2::Ident,
    /// How many tokens it is, with the one after it.
    tokens: usize,
}
fn object(t: &[TokenTree], end: char) -> Option<Object> {
    let punct = |i: usize, c: char| matches!(t.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c);
    let word = |i: usize, s: &str| matches!(t.get(i), Some(TokenTree::Ident(w)) if w.to_string() == s);
    let mut i = 0;
    while punct(i, '#') {
        i += 2;
    }
    if word(i, "pub") {
        i += 1 + matches!(t.get(i + 1), Some(TokenTree::Group(_))) as usize;
    }
    let (true, Some(TokenTree::Ident(name)), true) = (word(i, "struct"), t.get(i + 1), punct(i + 2, end)) else {
        return None;
    };
    let before: TokenStream = t[..i].iter().cloned().collect();
    Some(Object { before: before.into(), name: proc_macro2::Ident::new(&name.to_string(), name.span().into()), tokens: i + 3 })
}
fn root() -> PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map(Into::into).unwrap_or_default()
}

fn error(span: Span, msg: &str) -> TokenStream {
    let span = proc_macro2::Span::from(span);
    quote_spanned!(span=> ::core::compile_error!(#msg);).into()
}

/// The Goose exactly as written, padded so lines and columns are those of the Rust file.
fn source(tokens: &[TokenTree], first: Span, last: Span) -> String {
    let (l0, c0) = (first.start().line(), first.start().column());
    let (l1, c1) = (last.end().line(), last.end().column());
    let pad = "\n".repeat(l0.saturating_sub(1)) + &" ".repeat(c0.saturating_sub(1));
    if let Some(text) = first.local_file().and_then(|f| std::fs::read_to_string(f).ok()) {
        let lines: Vec<&str> = text.split('\n').collect();
        if l0 >= 1 && l1 <= lines.len() && (l0, c0) < (l1, c1) {
            let cut = |s: &str, a: usize, b: usize| s.chars().skip(a).take(b.saturating_sub(a)).collect::<String>();
            let body = if l0 == l1 {
                cut(lines[l0 - 1], c0 - 1, c1 - 1)
            } else {
                let mut b = cut(lines[l0 - 1], c0 - 1, usize::MAX);
                for l in &lines[l0..l1 - 1] {
                    b.push('\n');
                    b += l;
                }
                b.push('\n');
                b + &cut(lines[l1 - 1], 0, c1 - 1)
            };
            // Tokens another macro put together do not match the file they claim to be from.
            let body = body.replace("\r\n", "\n");
            let first_text = tokens[0].span().source_text().unwrap_or_default();
            if !first_text.is_empty() && body.starts_with(&first_text.replace("\r\n", "\n")) {
                return pad + &body + "\n";
            }
        }
    }
    let stream: TokenStream = tokens.iter().cloned().collect();
    stream.to_string()
}

fn locate(tokens: &[TokenTree], d: &Diag) -> Option<Span> {
    let mut best = None;
    for t in tokens {
        let s = t.span();
        let at = (d.line, d.col);
        let (a, b) = ((s.start().line(), s.start().column()), (s.end().line(), s.end().column()));
        if a <= at && at < b {
            best = Some(s);
            if let TokenTree::Group(g) = t {
                let inner: Vec<_> = g.stream().into_iter().collect();
                best = locate(&inner, d).or(Some(s));
            }
            break;
        }
    }
    best
}

fn finish(input: Input, object: Option<Object>, at: impl Fn(&Diag) -> Span) -> TokenStream {
    let key = fingerprint(&input);
    let (rust, deps) = match cached(&input, &key) {
        Ok(x) => x,
        Err(Error::Other(m)) => return error(at(&Diag { line: 0, col: 0, msg: String::new() }), &m),
        Err(Error::Goose(ds)) => {
            return ds
                .iter()
                .map(|d| {
                    let file = input.path.as_ref().map(|_| format!("{}:{}:{}: ", input.display, d.line, d.col));
                    error(at(d), &format!("goose: {}{}", file.unwrap_or_default(), d.msg))
                })
                .collect()
        }
    };
    let body: proc_macro2::TokenStream = rust.parse().expect("gosling: generated Rust does not lex");
    let line = Span::call_site().start();
    let module = format_ident!("__goose_{}_{}_{}", key, line.line(), line.column());
    // Naming the files in the output is what makes cargo rebuild when they change.
    let deps = deps.iter().chain(&input.path).map(|p| p.to_string_lossy().into_owned());
    // A name of its own goes before those of a glob, and has the visibility that was asked for.
    let object = object.map(|Object { before, name, .. }| quote!(#before use #module::#name;));
    quote! {
        #[doc(hidden)]
        mod #module {
            #body
            #(const _: &[u8] = ::core::include_bytes!(#deps);)*
        }
        #[allow(unused_imports)]
        pub use #module::*;
        #object
    }
    .into()
}

/// `gosling-cache/` in the crate, if it exists, holds the generated Rust to be checked in, so the
/// crate builds without Goose. Otherwise the user's cache saves time.
fn cached(input: &Input, key: &str) -> Result<(String, Vec<PathBuf>), Error> {
    let own = root().join("gosling-cache");
    let dir = if own.is_dir() {
        Some(own)
    } else {
        cache_dir()
    };
    let file = dir.as_ref().map(|d| d.join(format!("{key}.rs")));
    if let Some(text) = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()) {
        if let Some(hit) = check(&text) {
            return Ok(hit);
        }
    }
    let out = expand(input)?;
    if let (Some(d), Some(f)) = (&dir, &file) {
        let mut head = format!("// Generated by gosling from {}. Do not edit.\n", input.display);
        for p in &out.deps {
            let rel = p.strip_prefix(root().canonicalize().unwrap_or_default()).unwrap_or(p);
            head += &format!("//@ {} {}\n", hash(p).unwrap_or_default(), rel.display().to_string().replace('\\', "/"));
        }
        // Another rustc may be reading: write aside, then rename.
        let part = f.with_extension(format!("{}.part", std::process::id()));
        let _ = std::fs::create_dir_all(d);
        if std::fs::write(&part, head + &out.rust).is_ok() {
            let _ = std::fs::rename(&part, f);
        }
    }
    Ok((out.rust, out.deps))
}

fn hash(p: &Path) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Git on Windows changes line ends.
    let mut text = std::fs::read(p).ok()?;
    text.retain(|b| *b != b'\r');
    text.hash(&mut h);
    Some(format!("{:016x}", h.finish()))
}

fn check(text: &str) -> Option<(String, Vec<PathBuf>)> {
    let mut deps = Vec::new();
    for l in text.lines().skip(1).map_while(|l| l.strip_prefix("//@ ")) {
        let (want, rel) = l.split_once(' ')?;
        let p = root().join(rel);
        if hash(&p)? != want {
            return None;
        }
        deps.push(p);
    }
    Some((text.to_string(), deps))
}
