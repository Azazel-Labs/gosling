//! Goose's own compiler, unchanged, as a program that `gosling` runs while it expands a macro.
//! `build.rs` compiles it with the C++ compiler there is, once per machine.

use std::path::{Path, PathBuf};

mod cache;
pub use cache::dir as cache_dir;

/// The compiler and its standard library, or why there is none.
pub fn compiler() -> Result<(PathBuf, PathBuf), String> {
    let stdlib = || Path::new(env!("CARGO_MANIFEST_DIR")).join("goose").join("stdlib");
    if let Some(p) = std::env::var_os("GOSLING_GOOSE") {
        return Ok((p.into(), std::env::var_os("GOOSE_STDLIB").map_or_else(stdlib, Into::into)));
    }
    let exe = env!("GOSLING_GOOSE_EXE");
    if exe.is_empty() {
        return Err(env!("GOSLING_GOOSE_ERROR").replace("\\n", "\n"));
    }
    if !Path::new(exe).exists() {
        return Err(format!("{exe} is gone; build again, or run `cargo clean -p gosling-goose`"));
    }
    Ok((exe.into(), stdlib()))
}
