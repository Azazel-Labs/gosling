//! corpus <goose checkout> <out crate dir> <gosling crate dir>: puts Goose's own test programs
//! through the pipeline, as one crate whose binaries run the program named by its first argument.
use gosling_codegen::{expand, Input};
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Mutex;

fn main() {
    let a: Vec<PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let (test, out) = (a[0].join("test"), &a[1]);
    let _ = std::fs::remove_dir_all(out.join("src"));
    std::fs::create_dir_all(out.join("src")).unwrap();
    let mut files = vec![];
    let only = std::env::var("ONLY").ok();
    // As objects, which one thread makes, another runs and a third drops.
    let object = std::env::var_os("OBJECT").map(|_| "Program".to_string());
    for d in ["typing", "lifetimes", "codegen", "optimizer", "runtime", "storage", "stdlib", "coroutines", "threads"] {
        for f in std::fs::read_dir(test.join(d)).unwrap().flatten().map(|f| f.path()) {
            if only.as_ref().is_some_and(|o| !o.split(',').any(|o| d == o || f.file_stem().is_some_and(|s| s == o))) {
                continue;
            }
            let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
            if f.extension().is_some_and(|e| e == "goose") && test.join(format!("expected/{stem}.out")).exists() {
                files.push((stem, f));
            }
        }
    }
    files.sort();
    let total = files.len();
    let (queue, done, skipped) = (Mutex::new(files), Mutex::new(vec![]), Mutex::new(vec![]));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()) {
            s.spawn(|| loop {
                let Some((stem, path)) = queue.lock().unwrap().pop() else { break };
                let source = std::fs::read_to_string(&path).unwrap();
                let defines = source
                    .lines()
                    .next()
                    .and_then(|l| l.strip_prefix("// runtime-define: "))
                    .map(|d| d.split_whitespace().map(String::from).collect())
                    .unwrap_or_default();
                let input = Input { source, display: stem.clone(), path: Some(path), rt: "::gosling::__rt".into(), main: true, object: object.clone(), defines };
                match expand(&input) {
                    Ok(o) => {
                        std::fs::write(out.join(format!("src/t_{stem}.rs")), o.rust).unwrap();
                        done.lock().unwrap().push(stem);
                    }
                    Err(e) => skipped.lock().unwrap().push((stem, e.to_string())),
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort();
    // Several binaries, since one crate of all of it takes rustc more memory than many machines have.
    std::fs::create_dir_all(out.join("src/bin")).unwrap();
    let many = std::env::var("PER_BIN").map_or(100, |n| n.parse().unwrap());
    for (n, done) in done.chunks(many).enumerate() {
        let mut m = String::from("#![allow(warnings)]\n");
        for s in done {
            writeln!(m, "#[path = \"../t_{s}.rs\"] mod t_{s};").unwrap();
        }
        m += "fn main() {\n    let name = std::env::args().nth(1).unwrap();\n    let f: fn() = match name.as_str() {\n";
        for s in done {
            let run = match object {
                None => format!("t_{s}::main"),
                Some(_) => format!("|| {{ let mut p = t_{s}::Program::new(); drop(std::thread::Builder::new().stack_size(256 << 20).spawn(move || {{ p.main(); p }}).unwrap().join().unwrap()) }}"),
            };
            writeln!(m, "        \"{s}\" => {run},").unwrap();
        }
        m += "        _ => std::process::exit(99),\n    };\n    let t = std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap();\n    if t.join().is_err() { std::process::exit(1) }\n}\n";
        std::fs::write(out.join(format!("src/bin/c{n}.rs")), m).unwrap();
    }
    let dep = a[2].canonicalize().unwrap();
    std::fs::write(
        out.join("Cargo.toml"),
        format!("[package]\nname = \"corpus\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\ngosling = {{ path = {dep:?} }}\n[profile.dev]\ndebug = 0\nincremental = false\n[workspace]\n"),
    )
    .unwrap();
    println!("{total} programs, {} translated, {} refused:", done.len(), total - done.len());
    for (s, e) in skipped.into_inner().unwrap() {
        println!("  {s}: {}", e.lines().take(3).collect::<Vec<_>>().join(" | "));
    }
}
