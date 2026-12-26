#!/usr/bin/env python3
"""Goose's own benchmarks: native goose (clang and gcc), the same programs through gosling, and the
best of the repository's Rust versions. usage: bench.py <goose checkout> [size 0-2] [rounds]
ONLY=scene,calc in the environment picks some.

A few runs pick each side's best variant, then `rounds` rounds time those four in random order, as each
starts on the memory the one before it let go, which can be worth 15%. Where a file
lands in memory alone moves some of these by 8%, for as long as it stays there, so every round runs
fresh copies. The verdict compares medians and says level if a resampling of the rounds could go
either way (95%)."""
import math, os, random, pathlib, re, shutil, statistics, subprocess, sys, time
ROOT = pathlib.Path(__file__).resolve().parent
G = pathlib.Path(sys.argv[1]).resolve(); SIZE = int(sys.argv[2]) if len(sys.argv) > 2 else 1
REPS = int(sys.argv[3]) if len(sys.argv) > 3 else 21
src = (G / "bench/run_bench.py").read_text()
i = src.index("BENCHMARKS = ["); ns = {}
exec(src[i:src.index("\n]\n", i) + 3], ns)
W = pathlib.Path("/tmp/gosling-bench"); shutil.rmtree(W, ignore_errors=True); (W / "crate/src/bin").mkdir(parents=True)
GOOSE = os.environ.get("NATIVE_GOOSE", pathlib.Path(sys.argv[1]).resolve() / "build/goose")
(W / "crate/Cargo.toml").write_text(f'[package]\nname="b"\nversion="0.0.0"\nedition="2021"\n[dependencies]\ngosling={{path="{ROOT}/gosling"}}\n[profile.release]\ncodegen-units=1\n[workspace]\n')
def sh(*a, **k): return subprocess.run([str(x) for x in a], check=True, capture_output=True, text=True, **k).stdout
def size(text, n): return re.sub(r"(=\s*)[\d_]+(\s*;\s*//\s*BENCH_N)", rf"\g<1>{n}\g<2>", text)
for d in ("goose", "rust"):
    shutil.copytree(G / "bench" / d, W / d)
B = []
ONLY = os.environ.get("ONLY", "").split(",") if os.environ.get("ONLY") else None
for b in ns["BENCHMARKS"]:
    if ONLY and b["name"] not in ONLY: continue
    n = b["sizes"][SIZE]; exes = []
    for r in b["goose"]:
        if "par for" in r["label"]: continue
        f = W / "goose" / r["file"]; f.write_text(size(f.read_text(), n)); s = f.stem
        for cc in ("clang", "gcc"):
            sh(GOOSE, "build", "--cc", cc, "-o", W / f"{s}-{cc}", f); exes.append((f"goose-{cc}", s, W / f"{s}-{cc}"))
        rs = sh(ROOT / "target/release/gosling", "--main", f)
        (W / f"crate/src/{s}.rs").write_text(rs)
        (W / f"crate/src/bin/{s}.rs").write_text(f'#[path="../{s}.rs"] mod g;\nfn main() {{ g::main() }}\n')
        exes.append(("gosling", s, W / f"crate/target/release/{s}"))
    for r in b["rust"]:
        f = W / "rust" / r["file"]; f.write_text(size(f.read_text(), n)); e = W / f"{f.stem}-rs"
        sh("rustc", "-O", "-C", "codegen-units=1", "-o", e, f, cwd=W / "rust"); exes.append(("rust", f.stem, e))
    B.append((b["name"], n, exes))
sh("cargo", "build", "--release", cwd=W / "crate")
KINDS = ["goose-clang", "goose-gcc", "rust", "gosling"]
def run(exe):
    tmp = W / "fresh"; shutil.copyfile(exe, tmp); tmp.chmod(0o755)
    a = time.perf_counter(); o = subprocess.run([str(tmp)], capture_output=True, check=True).stdout
    t = time.perf_counter() - a; tmp.unlink()
    return t * 1e3, o.split(b"\n")[0:3].__repr__()
def lead(them, us):
    """gosling's lead in %, and whether that is more than noise"""
    pick = lambda v: statistics.median(random.choices(v, k=len(v)))
    r = sorted(pick(them) / pick(us) for _ in range(2000)); m = statistics.median(them) / statistics.median(us)
    return m, "faster" if r[50] > 1 else "slower" if r[-51] < 1 else "level"
ratios = {k: [] for k in KINDS}; tally = {k: {"faster": [], "level": [], "slower": []} for k in KINDS[:3]}
print(f"{'median ms':11}{'N':>10}" + "".join(f"{k:>13}" for k in KINDS) + "   gosling against clang, gcc, Rust")
for name, n, exes in B:
    out = set(); first = {}
    for e in exes:
        r = [run(e[2]) for _ in range(4)]; first[e] = min(x[0] for x in r); out |= {x[1] for x in r}
    best = {k: min((e for e in exes if e[0] == k), key=first.get)[2] for k in KINDS}; t = {k: [] for k in KINDS}
    for i in range(REPS):
        for k in random.sample(KINDS, 4): t[k].append(run(best[k])[0])
    med = {k: statistics.median(v) for k, v in t.items()}; said = []
    for k in KINDS: ratios[k].append(med[k] / med["gosling"])
    for k in KINDS[:3]:
        m, v = lead(t[k], t["gosling"]); tally[k][v].append(name); said.append(f"{v} {(m - 1) * 100:+.0f}%" if v != "level" else "level")
    print(f"{name:11}{n:>10}" + "".join(f"{med[k]:13.1f}" for k in KINDS) + "   " + ", ".join(said) + ("" if len(out) == 1 else "   OUTPUT DIFFERS"), flush=True)
print("time, gosling = 1, geometric mean: " + ", ".join(f"{k} {math.exp(statistics.mean(map(math.log, v))):.3f}" for k, v in ratios.items()))
for k, v in tally.items(): print(f"against {k}: " + "; ".join(f"{w} {len(x)}" + (f" ({', '.join(x)})" if w != "faster" and x else "") for w, x in v.items()))
