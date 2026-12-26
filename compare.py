#!/usr/bin/env python3
"""Normal Rust, native Goose and gosling on the same work.
usage: compare.py <goose checkout> [reps] [--json file]

General programs: Goose's own benchmarks, each language's everyday version (Vec<String>, Box trees,
HashMap; the first Rust row of bench/run_bench.py). Whole-process time and peak memory.
Number crunching: Goose's `simd for` kernels, against compare/, the same as ordinary safe Rust. Each
times itself. Outputs must agree, or the run stops. All single-threaded. Medians of runs in random
order, each from a fresh copy of the program (see bench.py)."""
import json, math, os, random, pathlib, re, shutil, statistics, subprocess, sys, time
ROOT = pathlib.Path(__file__).resolve().parent
G = pathlib.Path(sys.argv[1]).resolve(); REPS = int(sys.argv[2]) if len(sys.argv) > 2 else 9
GOOSE = os.environ.get("NATIVE_GOOSE", pathlib.Path(sys.argv[1]).resolve() / "build/goose")
W = pathlib.Path("/tmp/gosling-compare"); shutil.rmtree(W, ignore_errors=True); (W / "c/src/bin").mkdir(parents=True)
(W / "c/Cargo.toml").write_text(f'[package]\nname="b"\nversion="0.0.0"\nedition="2021"\n[dependencies]\ngosling={{path="{ROOT}/gosling"}}\n[profile.release]\ncodegen-units=1\n[workspace]\n')
def sh(*a, **k): return subprocess.run([str(x) for x in a], check=True, capture_output=True, text=True, **k).stdout
def loc(p):
    s = re.sub(r"/\*.*?\*/", "", p.read_text(), flags=re.S)
    return sum(1 for l in s.split("\n") if l.split("//")[0].strip())
src = (G / "bench/run_bench.py").read_text(); i = src.index("BENCHMARKS = ["); ns = {}
exec(src[i:src.index("\n]\n", i) + 3], ns)
for d in ("goose", "rust"): shutil.copytree(G / "bench" / d, W / d)
def goose(name, f):
    for cc in ("clang", "gcc"): sh(GOOSE, "build", "--cc", cc, "-o", W / f"{name}-{cc}", f)
    (W / f"c/src/{name}.rs").write_text(sh(ROOT / "target/release/gosling", "--main", f))
    (W / f"c/src/bin/{name}.rs").write_text(f'#[path="../{name}.rs"] mod g;\nfn main() {{ g::main() }}\n')
    return {"goose, clang": W / f"{name}-clang", "goose, gcc": W / f"{name}-gcc", "gosling": W / f"c/target/release/{name}"}
COLS = ["rust", "rust, native cpu", "goose, clang", "goose, gcc", "gosling"]
rows = []
for b in ns["BENCHMARKS"]:
    n = b["sizes"][1]
    for d in ("goose", "rust"):
        for f in (W / d).iterdir():
            f.write_text(re.sub(r"(=\s*)[\d_]+(\s*;\s*//\s*BENCH_N)", r"\g<1>%d\g<2>" % n, f.read_text()))
    # Goose's first version of `words` has a hash table of its own; its standard one is the match for HashMap.
    gf = W / "goose" / ("words_dictionary.goose" if b["name"] == "words" else b["goose"][0]["file"])
    rf = W / "rust" / b["rust"][0]["file"]
    exe = goose(gf.stem, gf)
    for col, flags in (("rust", []), ("rust, native cpu", ["-C", "target-cpu=native"])):
        exe[col] = W / f"{rf.stem}-{len(flags)}"
        sh("rustc", "-O", "-C", "codegen-units=1", *flags, "-o", exe[col], rf, cwd=W / "rust")
    rows.append(dict(name=b["name"], kind="general", exe=exe, loc=(loc(rf), loc(gf))))
sh("cargo", "build", "--release", cwd=ROOT / "compare")
sh("cargo", "build", "--release", "--target-dir", W / "native", cwd=ROOT / "compare", env={**os.environ, "RUSTFLAGS": "-C target-cpu=native"})
K = G / "bench/spmd/kernels"
for p in sorted((ROOT / "compare/src/bin").glob("*.rs")):
    n = p.stem
    exe = goose("simd_" + n, K / f"{n}.goose")
    exe |= {"rust": ROOT / f"compare/target/release/{n}", "rust, native cpu": W / f"native/release/{n}"}
    rows.append(dict(name=n, kind="number crunching", exe=exe, loc=None))
sh("cargo", "build", "--release", cwd=W / "c")
def run(exe):
    f = W / "fresh"; shutil.copyfile(exe, f); f.chmod(0o755)
    t = time.perf_counter(); p = subprocess.Popen([str(f)], stdout=subprocess.PIPE); out = p.stdout.read()
    _, st, ru = os.wait4(p.pid, 0); p.returncode = st; assert st == 0, exe
    ms = (time.perf_counter() - t) * 1e3; f.unlink()
    return ms, ru.ru_maxrss / 1024, out.decode()
for r in rows:
    ms = {c: [] for c in COLS}; mem = {}; outs = set()
    reps = REPS if r["kind"] == "general" else max(3, REPS // 4)
    for i in range(reps):
        for c in random.sample(COLS, 5):
            t, m, o = run(r["exe"][c])
            if r["kind"] != "general": t = float(re.search(r"time_ms ([\d.]+)", o)[1]); o = o.split("checksum")[1]
            ms[c].append(t); mem[c] = m; outs.add(o.strip())
    if len(outs) != 1: sys.exit(f"{r['name']}: outputs differ: {outs}")
    r["ms"] = {c: statistics.median(v) for c, v in ms.items()}; r["mb"] = mem; del r["exe"]
for kind in ("general", "number crunching"):
    R = [r for r in rows if r["kind"] == kind]
    print(f"\n{kind:18}" + "".join(f"{c:>18}" for c in COLS) + "    ms" + ("      peak MB: rust/goose/gosling   lines: rust/goose" if kind == "general" else ""))
    for r in R:
        extra = f"      {r['mb']['rust']:6.0f} {r['mb']['goose, clang']:6.0f} {r['mb']['gosling']:6.0f}{r['loc'][0]:17} {r['loc'][1]:5}" if r["loc"] else ""
        print(f"{r['name']:18}" + "".join(f"{r['ms'][c]:18.1f}" for c in COLS) + "      " + extra)
    gm = lambda f: math.exp(statistics.mean(math.log(f(r)) for r in R))
    print(f"{'time, gosling = 1':18}" + "".join(f"{gm(lambda r: r['ms'][c] / r['ms']['gosling']):18.2f}" for c in COLS))
    if kind == "general": print("memory, gosling = 1: " + ", ".join(f"{c} {gm(lambda r: r['mb'][c] / r['mb']['gosling']):.2f}" for c in COLS))
if "--json" in sys.argv: pathlib.Path(sys.argv[sys.argv.index("--json") + 1]).write_text(json.dumps(rows, indent=1))
