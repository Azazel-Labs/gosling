//! Compiles Goose's compiler to a program, and keeps it where every project on the machine finds it.
//! Without a C++ compiler the build goes on: a crate with all its Goose in `gosling-cache/` has no
//! use for one, and any other gets an error that says what is missing.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCES: [&str; 5] =
    ["goose/src/main.cpp", "goose/src/process.cpp", "goose/src/progress.cpp", "goose/src/version.cpp", "shim/stubs.cpp"];

#[path = "src/cache.rs"]
mod cache;

fn main() {
    println!("cargo:rerun-if-changed=goose");
    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-env-changed=GOSLING_HOME");
    println!("cargo:rerun-if-env-changed=GOSLING_GOOSE");
    let built = if std::env::var_os("CARGO_FEATURE_BUILD").is_none() {
        Err("this gosling is without Goose's compiler, as its feature `goose` is off, and gosling-cache/ \
             does not have this. Build once with the feature on, and commit what that adds there.".into())
    } else if std::env::var_os("GOSLING_GOOSE").is_some() {
        Err("built to use the Goose compiler GOSLING_GOOSE names, which is not set now".into())
    } else {
        let c = compiler();
        if c.is_err() {
            // Not there, so cargo tries again next time: a compiler may have been installed.
            println!("cargo:rerun-if-changed=again");
        }
        c
    };
    let (exe, error) = match built {
        Ok(p) => (p.display().to_string(), String::new()),
        Err(e) => (String::new(), e),
    };
    if !exe.is_empty() {
        // Built again if someone clears the place it is kept in.
        println!("cargo:rerun-if-changed={exe}");
    }
    println!("cargo:rustc-env=GOSLING_GOOSE_EXE={exe}");
    println!("cargo:rustc-env=GOSLING_GOOSE_ERROR={}", error.trim().replace('\r', "").replace('\n', "\\n"));
}

fn fingerprint(dir: &Path, h: &mut DefaultHasher) {
    let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).collect();
    files.sort();
    for f in files {
        if f.is_dir() {
            fingerprint(&f, h);
        } else {
            f.file_name().hash(h);
            std::fs::read(&f).unwrap_or_default().hash(h);
        }
    }
}

fn compiler() -> Result<PathBuf, String> {
    let target = std::env::var("TARGET").unwrap();
    let suffix = if target.contains("windows") { ".exe" } else { "" };
    let mut h = DefaultHasher::new();
    for d in ["goose/src", "goose/third_party", "shim"] {
        fingerprint(Path::new(d), &mut h);
    }
    include_str!("build.rs").hash(&mut h);
    let home = cache::dir().filter(|p| std::fs::create_dir_all(p).is_ok());
    let home = home.unwrap_or_else(|| std::env::var_os("OUT_DIR").unwrap().into());
    let exe = home.join(format!("goose-{target}-{:016x}{}", h.finish(), suffix));
    if exe.exists() {
        return Ok(exe);
    }
    let cxx = cc::Build::new()
        .cpp(true)
        // Fast enough as it is, and a minute sooner there.
        .opt_level(0)
        .debug(false)
        .warnings(false)
        .cargo_metadata(false)
        .try_get_compiler()
        .map_err(|e| missing(&e.to_string()))?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("goose");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let msvc = cxx.is_like_msvc();
    let tool = || {
        if target.contains("apple") && std::env::var("HOST").is_ok_and(|h| h == target) {
            // For this Mac, whatever its version. What Rust programs are for by default is older than
            // some of C++20, which Apple's compiler then refuses.
            let mut c = Command::new(cxx.path());
            c.env_remove("MACOSX_DEPLOYMENT_TARGET");
            c
        } else {
            cxx.to_command()
        }
    };
    // Not goose/src, whose process.h would stand in for the one Windows has.
    let includes = ["shim", "goose/third_party/subprocess"];

    // The big one beside the small ones.
    let mut running = vec![];
    let mut objects = vec![];
    for s in SOURCES {
        let object = out.join(Path::new(s).with_extension("o").file_name().unwrap());
        let mut c = tool();
        if msvc {
            c.args(["/std:c++20", "/permissive-", "/utf-8", "/EHsc", "/bigobj", "/W0", "/D_CRT_SECURE_NO_WARNINGS", "/c", s]);
            c.arg(format!("/Fo{}", object.display()));
            c.args(includes.map(|i| format!("/I{i}")));
        } else {
            c.args(["-std=c++20", "-w", "-c", s, "-o"]).arg(&object);
            c.args(includes.map(|i| format!("-I{i}")));
            if target.contains("apple") {
                c.args(["-include", "shim/jthread.h"]);
            }
            if target.contains("windows") {
                // More functions than an object file has room for otherwise.
                c.arg("-Wa,-mbig-obj");
            }
        }
        c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        running.push((s, c.spawn().map_err(|e| missing(&e.to_string()))?));
        objects.push(object);
    }
    for (s, child) in running {
        let o = child.wait_with_output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err(failed(&format!("compiling {s}"), &o));
        }
    }

    // A name of its own until it is whole: another build may be at the same thing.
    let part = exe.with_extension(format!("part{}{}", std::process::id(), suffix));
    let mut c = tool();
    c.args(&objects);
    if msvc {
        c.arg(format!("/Fe{}", part.display())).args(["/link", "/STACK:67108864"]);
    } else {
        c.arg("-o").arg(&part).arg("-pthread");
        if target.contains("windows") {
            c.args(["-Wl,--stack,67108864", "-static"]);
        } else if target.contains("apple") {
            c.arg("-Wl,-stack_size,0x4000000");
        } else {
            c.arg("-ldl");
        }
    }
    let o = c.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(failed("linking", &o));
    }
    for o in objects {
        let _ = std::fs::remove_file(o);
    }
    if std::fs::rename(&part, &exe).is_err() && !exe.exists() {
        return Err(format!("cannot write {}", exe.display()));
    }
    Ok(exe)
}

fn missing(why: &str) -> String {
    let get = if cfg!(windows) {
        "Install the Visual Studio Build Tools with \"Desktop development with C++\"."
    } else if cfg!(target_os = "macos") {
        "Run `xcode-select --install`."
    } else {
        "Install one, as with `apt install g++` or `dnf install gcc-c++`."
    };
    format!("no C++ compiler to build Goose's with. {get}\n({why})")
}

fn failed(what: &str, o: &std::process::Output) -> String {
    let text = [&o.stderr[..], &o.stdout[..]].concat();
    let text = String::from_utf8_lossy(&text);
    let mut lines: Vec<_> = text.lines().filter(|l| ["error", "undefined", "cannot"].iter().any(|w| l.contains(w))).take(8).collect();
    if lines.is_empty() {
        lines = text.lines().filter(|l| !l.trim().is_empty()).take(12).collect();
    }
    format!("building Goose's compiler failed, {what}. It needs C++20: gcc 11, clang 14, Xcode 14.3 or Visual Studio 2022, or later.\n{}", lines.join("\n"))
}

