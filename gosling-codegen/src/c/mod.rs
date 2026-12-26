//! C to Rust, for the C that Goose writes and no other. It has no bit fields, no `setjmp`, no
//! variable-length arrays; what it does have and this does not know is an error, never a guess.

mod emit;
mod jumps;
mod parse;
mod pre;

use std::path::Path;

pub type Res<T> = Result<T, String>;

fn fail<T>(line: u32, what: &str) -> Res<T> {
    Err(format!("line {line} of the C: {what}"))
}

/// What a compiler for 64-bit x86 would define, of what Goose's C asks for. No operating system: the
/// parts that need one are in the runtime, which a real compiler gets.
const X86: &[(&str, &str)] = &[("__x86_64__", "1"), ("__SSE2__", "1")];
const COMPILER: &[(&str, &str)] = &[
    ("__clang__", "1"),
    ("__clang_major__", "18"),
    ("__GNUC__", "4"),
    ("__SIZEOF_INT128__", "16"),
    ("__SIZEOF_POINTER__", "8"),
    ("__STDC_VERSION__", "201710L"),
];

/// `dir` is where a file is that the C includes itself.
pub fn translate(c: &str, x86: bool, defines: &[(&str, &str)], dir: &Path) -> Res<String> {
    let mut all = COMPILER.to_vec();
    if x86 {
        all.extend(X86);
    }
    all.extend(defines);
    let tokens = pre::Preprocessor::run(c, &all, &|n| match header(n) {
        Some(h) => Some(h.into()),
        None => std::fs::read_to_string(dir.join(n)).ok().map(Into::into),
    })?;
    let unit = parse::Parser::run(tokens)?;
    emit::Emitter::new(&unit).unit()
}

fn header(name: &str) -> Option<&'static str> {
    Some(match name {
        "stdint.h" | "stddef.h" => include_str!("types.h"),
        "string.h" | "stdlib.h" | "stdio.h" | "math.h" | "malloc.h" => include_str!("libc.h"),
        "immintrin.h" => include_str!("../immintrin.h"),
        _ => return None,
    })
}
