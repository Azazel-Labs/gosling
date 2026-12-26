//! Goose source in, Rust source out.
//!
//! The real Goose compiler does everything that makes Goose Goose: type and lifetime checking,
//! data-stack assignment, inlining, bounds-check elimination and in-place construction. It writes
//! C, `c` turns that into Rust, and `lower` rewrites the result so it is fit to live in a Rust
//! crate. rustc then optimises it with the rest of the program.

mod api;
mod arm;
mod branches;
pub mod c;
mod constants;
mod helpers;
mod lanes;
mod lower;
mod matrix;
mod reads;
mod recursion;
mod remainder;
mod runtime;
mod strided;
mod threads;


use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// The Goose runtime this was written against. The runtime vendored in `gosling` has the same one.
pub const RUNTIME: &str = "946b329085cc";

pub use gosling_goose::cache_dir;

pub struct Input {
    pub source: String,
    /// What runtime failures call the file.
    pub display: String,
    /// Where the source lives, when it is a file of its own and may import its neighbours.
    pub path: Option<PathBuf>,
    /// Path to the `gosling` crate's runtime support, normally `::gosling::__rt`.
    pub rt: String,
    /// Expose `pub fn main()` running the Goose `main`, which then need not export anything.
    pub main: bool,
    /// The name of a type each value of which is a program of its own, with what it exports as methods.
    /// Otherwise there is one for every thread, and functions.
    pub object: Option<String>,
    /// Runtime switches, as `goose -D`: `GS_DEBUG=1` checks for overflow.
    pub defines: Vec<String>,
}

pub struct Output {
    pub rust: String,
    /// Goose files other than the standard library the result depends on.
    pub deps: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Diag {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

#[derive(Debug)]
pub enum Error {
    Goose(Vec<Diag>),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Other(m) => f.write_str(m),
            Error::Goose(ds) => {
                for d in ds {
                    writeln!(f, "{}:{}: {}", d.line, d.col, d.msg)?;
                }
                Ok(())
            }
        }
    }
}

type Result<T> = std::result::Result<T, Error>;
pub(crate) fn err<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Other(m.into()))
}

fn run(cmd: &mut Command, what: &str) -> Result<std::process::Output> {
    cmd.output().or_else(|e| {
        err(format!(
            "gosling: cannot run {what} ({}: {e}). GOSLING_GOOSE names another to use.",
            cmd.get_program().to_string_lossy()
        ))
    })
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}
#[cfg(not(unix))]
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    // Links are for administrators on Windows.
    if from.is_file() {
        return std::fs::copy(from, to).map(drop);
    }
    // Not into what builds leave, or the like.
    if from.file_name().is_some_and(|n| n == "target" || n.to_string_lossy().starts_with('.')) {
        return Ok(());
    }
    std::fs::create_dir(to)?;
    for f in std::fs::read_dir(from)?.flatten() {
        if f.path().is_dir() || f.path().extension().is_some_and(|e| e == "goose") {
            link(&f.path(), &to.join(f.file_name()))?;
        }
    }
    Ok(())
}

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> std::io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!("gosling-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir(&p)?;
        Ok(TempDir(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct Goose<'a> {
    bin: PathBuf,
    stdlib: PathBuf,
    file: &'a Path,
}
impl Goose<'_> {
    fn command(&self) -> Command {
        let mut c = Command::new(&self.bin);
        c.env("GOOSE_STDLIB", &self.stdlib);
        c
    }
}
impl Goose<'_> {
    /// `goose doc`: signatures in a normal form, or one declaration with its fields.
    pub(crate) fn doc(&self, name: Option<&str>) -> Result<String> {
        let mut c = self.command();
        c.arg("doc").arg(self.file).args(name);
        let o = run(&mut c, "goose")?;
        if !o.status.success() {
            return err(String::from_utf8_lossy(&o.stderr).into_owned());
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    }
}

const PIPELINE: [&str; 23] = [
    include_str!("matrix.rs"),
    include_str!("reads.rs"),
    include_str!("remainder.rs"),
    include_str!("helpers.rs"),
    include_str!("constants.rs"),
    include_str!("threads.rs"),
    include_str!("branches.rs"),
    include_str!("recursion.rs"),
    include_str!("strided.rs"),
    include_str!("lanes.rs"),
    include_str!("runtime.rs"),
    include_str!("arm.rs"),
    include_str!("immintrin.h"),
    include_str!("lib.rs"),
    include_str!("lower.rs"),
    include_str!("api.rs"),
    include_str!("c/mod.rs"),
    include_str!("c/pre.rs"),
    include_str!("c/parse.rs"),
    include_str!("c/jumps.rs"),
    include_str!("c/emit.rs"),
    include_str!("c/libc.h"),
    include_str!("c/types.h"),
];

/// A stable name for one piece of Goose.
pub fn fingerprint(input: &Input) -> String {
    // DefaultHasher::new() has fixed keys; hashing this crate's source guards against a changed pipeline.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // The same with Windows line ends, for the sake of a gosling-cache/ that others made.
    let unix = |s: &str| s.replace('\r', "");
    (RUNTIME, PIPELINE.map(unix), unix(&input.source), &input.display, &input.rt, input.main, &input.object, &input.defines).hash(&mut h);
    format!("{:016x}", h.finish())
}

pub fn expand(input: &Input) -> Result<Output> {
    let io = |e: std::io::Error| Error::Other(format!("gosling: {e}"));
    let tmp = TempDir::new().map_err(io)?;
    let c_path = tmp.0.join("goose_unit.c");
    let (bin, stdlib) = gosling_goose::compiler().map_err(|e| Error::Other(format!("gosling: {e}")))?;
    let mut src = match &input.path {
        Some(p) => p.clone(),
        None => tmp.0.join("inline.goose"),
    };
    if input.path.is_none() {
        std::fs::write(&src, &input.source).map_err(io)?;
    }
    // The file's own directory, where `src` has to be somewhere else.
    let mut moved: Option<(PathBuf, PathBuf)> = None;
    if !input.main {
        if let Some(text) = api::prepare(&input.source, &Goose { bin: bin.clone(), stdlib: stdlib.clone(), file: &src }) {
            if let Some(p) = &input.path {
                // A changed copy, among links to the neighbours it may import.
                let from = p.canonicalize().map_err(io)?.parent().unwrap().to_path_buf();
                let to = tmp.0.join("src");
                std::fs::create_dir(&to).map_err(io)?;
                for f in std::fs::read_dir(&from).map_err(io)?.flatten() {
                    if Some(&*f.file_name()) != p.file_name() {
                        link(&f.path(), &to.join(f.file_name())).map_err(io)?;
                    }
                }
                src = to.join(p.file_name().unwrap());
                moved = Some((to, p.parent().unwrap().to_path_buf()));
            }
            std::fs::write(&src, text).map_err(io)?;
        }
    }
    let goose = Goose { bin, stdlib, file: &src };
    // Goose names files in full, with `/` on Windows too. Everyone else calls them as `display` does.
    let near = input.display.rsplit_once('/').map_or("", |x| x.0);
    let dirs = [moved.as_ref().map(|m| &*m.0), input.path.as_deref().and_then(Path::parent)];
    let original = |s: &str| {
        dirs.iter().flatten().fold(s.to_string(), |s, d| {
            // Only where a name starts: an `#include` may have the same directory after some `../`.
            let near = if near.is_empty() { String::new() } else { format!("{near}/") };
            s.replace(&format!("\"{}/", slashes(d)), &format!("\"{near}"))
        })
    };

    // 1. Goose -> C.
    let dep_path = tmp.0.join("deps.d");
    let mut cmd = goose.command();
    cmd.args(["--diagnostics", "json", "--depfile"]).arg(&dep_path);
    if !input.main {
        cmd.arg("--header").arg(tmp.0.join("unit.h"));
    }
    for d in &input.defines {
        cmd.arg(format!("-D{d}"));
    }
    cmd.arg("-o").arg(&c_path).arg(&src);
    let o = run(&mut cmd, "goose")?;
    if !o.status.success() || !c_path.exists() {
        return Err(diagnostics(&o, &src, &original));
    }
    let mut c = std::fs::read_to_string(&c_path).map_err(io)?;
    if !c.contains(&format!("GS_RUNTIME_VERSION {RUNTIME}")) {
        return err(format!(
            "gosling: this goose is another version than the runtime gosling ships ({RUNTIME}). \
             Unset GOSLING_GOOSE for the one gosling comes with."
        ));
    }
    if c.lines().any(|l| l.starts_with("    gs_dl_bind(")) {
        return err("gosling: extern \"lib\" { } blocks are not supported; declare an `extern fn` and define it in Rust.");
    }
    c = portable(&c);
    if input.path.is_none() {
        let file = slashes(&src);
        c = c.replace(&format!("\"{file}\""), &format!("{:?}", input.display));
        c = c.replace("\"inline.goose\"", &format!("{:?}", input.display));
    }
    c = original(&c);
    std::fs::write(&c_path, &c).map_err(io)?;

    // 2. C -> Rust, and 3. Rust that can live in a crate, with a safe interface in front. The result
    // is for every platform, whichever this is.
    let translate = |x86: bool, defines: &[(&str, &str)]| {
        c::translate(&c, x86, defines, &tmp.0)
            .map_err(|e| Error::Other(format!("gosling: cannot translate the C goose wrote: {e}")))
    };
    // On x86-64 a `simd for` keeps the lanes Goose wrote for it, at SSE2, AVX2 and AVX-512, in the
    // form Goose has for compilers without vector types.
    let rs = translate(true, &[("GS_VEC", "0"), ("GS_SPMD_INTRIN", "1")])?;
    let mut raw = lower::lower(&rs, &c, false, input.object.is_some())?;
    let text = raw.items.to_string();
    if text.contains("__m128") || text.contains("target_feature") {
        // Elsewhere it is a loop, for LLVM to make the most of.
        let rs = translate(false, &[("GS_VEC", "0"), ("GS_SIMD", "0"), ("GS_SPMD", "0")])?;
        let plain = lower::lower(&rs, &c, false, input.object.is_some())?.items;
        let arm = quote::quote!(all(target_arch = "aarch64", target_endian = "little"));
        if text.contains("__m128") {
            // NEON's registers are as wide as SSE2's, and the baseline is all of it there is.
            let rs = translate(true, &[("GS_VEC", "0"), ("GS_SIMD", "0"), ("GS_SPMD_INTRIN", "1")])?;
            raw.elsewhere.push((arm.clone(), lower::lower(&rs, &c, true, input.object.is_some())?.items));
            raw.elsewhere.push((quote::quote!(not(any(target_arch = "x86_64", #arm))), plain));
        } else {
            raw.elsewhere.push((quote::quote!(not(target_arch = "x86_64")), plain));
        }
    }
    let rust = api::assemble(raw, &goose, input)?;

    let deps = std::fs::read_to_string(&dep_path).unwrap_or_default();
    let deps = match &moved {
        // Where links are copies, those would not change with the files.
        Some((to, from)) => deps.replace(&escaped(to), &escaped(from)),
        None => deps,
    };
    Ok(Output { rust, deps: parse_deps(&deps, input.path.as_deref()) })
}

fn slashes(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// As a depfile has it.
fn escaped(p: &Path) -> String {
    slashes(p).replace(' ', "\\ ")
}

/// Goose's C has a plain C path beside every compiler extension it uses, for TinyCC and MSVC.
/// This picks that path where `c` does not know the extension.
fn portable(c: &str) -> String {
    let mut out = String::with_capacity(c.len());
    let mut zeroed = std::collections::BTreeSet::new();
    let mut code = false;
    for l in c.lines() {
        code |= l == "/* ---- code ---- */";
        let l = match l {
            "#define GS_ADDC_BUILTIN 1" => "",
            // The stack descriptors are a thread-local array of `lower`'s, not a heap block.
            _ if l.starts_with("    gs_stks = (gs_stack *)gs_aligned_calloc(") => "",
            "    gs_aligned_free(gs_stks);" | "    gs_stks = NULL;" => "",
            // Ours has the types and signatures alone; `lower` binds them to core::arch.
            "#include <immintrin.h>" => "#include \"immintrin.h\"",
            _ if l.starts_with("#define GS_SIMD_LOOP ") => "#define GS_SIMD_LOOP",
            _ if l.starts_with("#define GS_SPMD_REST ") => "#define GS_SPMD_REST",
            // A barrier against LLVM's vectoriser computing a division in the wrong lanes. rustc
            // has the same LLVM, so it needs one too: `lower` supplies it.
            _ if l.starts_with("#define GS_DIVQ(T, q)") => {
                "#define GS_DIVQ(T, q) ((T)gosling_opaque((uint64_t)(q)))\nextern uint64_t gosling_opaque(uint64_t);"
            }
            _ if l.starts_with("#if __has_builtin(__builtin_elementwise_") => "#if 0",
            _ => l,
        };
        let l = &*l.replace("__builtin_fma", "fma");
        // `(gs_f64){0}` is just 0. `(Shape_g){0}` zeroes all of the value, and Goose relies on
        // that for the bytes of a union past the variant in use; `c` would zero the first
        // variant only. It becomes a call that `lower` turns into mem::zeroed.
        let mut rest = l;
        while let Some(i) = rest.find("){0}") {
            let open = rest[..i].rfind('(').unwrap_or(0);
            let ty = &rest[open + 1..i];
            let scalar = ["gs_i", "gs_u", "gs_f"].iter().any(|p| {
                ty.strip_prefix(p).is_some_and(|n| n.parse::<u32>().is_ok())
            }) || matches!(ty, "float" | "double" | "uint8_t" | "int8_t" | "int64_t" | "uint64_t");
            if scalar {
                out += &rest[..open];
                out += &format!("(({ty})0)");
            } else if code && !ty.is_empty() && ty.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out += &rest[..open];
                out += &format!("gosling_zero_{ty}()");
                zeroed.insert(ty.to_string());
            } else {
                out += &rest[..i + 4];
            }
            rest = &rest[i + 4..];
        }
        out += rest;
        out.push('\n');
    }
    let decls: String = zeroed.iter().map(|t| format!("extern {t} gosling_zero_{t}(void);\n")).collect();
    // Rust detects the CPU, not Goose's inline assembly.
    let level = "extern int gosling_simd_level(void);\n#define gs_simd_level gosling_simd_level\n";
    out.replacen("/* ---- prototypes ---- */", &format!("/* ---- prototypes ---- */\n{level}{decls}"), 1)
}

fn parse_deps(d: &str, root: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = root.and_then(|r| r.parent()) else { return vec![] };
    let d = d.replace("\\\n", " ").replace("\\ ", "\u{1}");
    let list = d.split_once(": ").map_or("", |x| x.1);
    list.split_whitespace()
        .map(|p| PathBuf::from(p.replace('\u{1}', " ").trim_end_matches(':')))
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| dir.canonicalize().is_ok_and(|d| p.starts_with(d)))
        .collect()
}

fn diagnostics(o: &std::process::Output, src: &Path, original: &dyn Fn(&str) -> String) -> Error {
    let out = String::from_utf8_lossy(&o.stdout);
    let list = out
        .find('[')
        .and_then(|i| serde_json::from_str::<Vec<serde_json::Value>>(out[i..].trim()).ok())
        .unwrap_or_default();
    let same = |f: &str| Path::new(f) == src;
    let diags: Vec<Diag> = list
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| {
            let mut msg = d["message"].as_str().unwrap_or("error").to_string();
            let file = d["file"].as_str().unwrap_or("");
            if !file.is_empty() && !same(file) {
                msg = format!("{}:{}: {msg}", original(&format!("\"{}", slashes(Path::new(file))))[1..].to_string(), d["line"]);
            }
            for r in d["related"].as_array().into_iter().flatten() {
                msg += &format!("\n  {}", r["message"].as_str().unwrap_or("").split(" instantiated from ").next().unwrap());
            }
            Diag {
                line: d["line"].as_u64().unwrap_or(1) as usize,
                col: d["col"].as_u64().unwrap_or(1) as usize,
                msg,
            }
        })
        .collect();
    if diags.is_empty() {
        return Error::Other(format!("gosling: goose failed:\n{out}{}", String::from_utf8_lossy(&o.stderr)));
    }
    Error::Goose(diags)
}
