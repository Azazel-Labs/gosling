#!/usr/bin/env python3
"""Goose's own `simd for` kernels (bench/spmd): native goose against gosling. Each program times its
kernel itself. usage: bench_simd.py <goose checkout> [rounds]"""
import math, os, pathlib, re, shutil, statistics, subprocess, sys
ROOT = pathlib.Path(__file__).resolve().parent
K = pathlib.Path(sys.argv[1]).resolve() / "bench/spmd/kernels"; ROUNDS = int(sys.argv[2]) if len(sys.argv) > 2 else 3
GOOSE = os.environ.get("NATIVE_GOOSE", pathlib.Path(sys.argv[1]).resolve() / "build/goose")
W = pathlib.Path("/tmp/gosling-simd"); shutil.rmtree(W, ignore_errors=True); (W / "c/src/bin").mkdir(parents=True)
(W / "c/Cargo.toml").write_text(f'[package]\nname="b"\nversion="0.0.0"\nedition="2021"\n[dependencies]\ngosling={{path="{ROOT}/gosling"}}\n[profile.release]\ncodegen-units=1\n[workspace]\n')
names = sorted(p.stem for p in K.glob("*.goose") if "." not in p.stem)
def sh(*a, **k): return subprocess.run([str(x) for x in a], check=True, capture_output=True, text=True, **k).stdout
for n in names:
    for cc in ("clang", "gcc"): sh(GOOSE, "build", "--cc", cc, "-o", W / f"{n}-{cc}", K / f"{n}.goose")
    (W / f"c/src/{n}.rs").write_text(sh(ROOT / "target/release/gosling", "--main", K / f"{n}.goose"))
    (W / f"c/src/bin/{n}.rs").write_text(f'#[path="../{n}.rs"] mod g;\nfn main() {{ g::main() }}\n')
sh("cargo", "build", "--release", cwd=W / "c")
cols = {"goose-clang": lambda n: (W / f"{n}-clang", {}), "goose-gcc": lambda n: (W / f"{n}-gcc", {}),
        "gosling": lambda n: (W / f"c/target/release/{n}", {}), "at AVX2": lambda n: (W / f"c/target/release/{n}", {"GOSLING_SIMD": "1"}),
        "at SSE2": lambda n: (W / f"c/target/release/{n}", {"GOSLING_SIMD": "0"})}
ratio = {c: [] for c in cols}
print(f"{'kernel':18}" + "".join(f"{c:>13}" for c in cols) + "   (ms)")
for n in names:
    t = {c: [] for c in cols}; sums = set()
    for _ in range(ROUNDS):
        for c, f in cols.items():
            exe, env = f(n); o = sh(exe, env={**os.environ, **env})
            t[c].append(float(re.search(r"time_ms\D*([\d.]+)", o)[1])); sums.add(re.search(r"checksum\W*(\w+)", o)[1])
    b = {c: min(v) for c, v in t.items()}
    for c in cols: ratio[c].append(b[c] / b["gosling"])
    print(f"{n:18}" + "".join(f"{b[c]:13.3f}" for c in cols) + ("" if len(sums) == 1 else f"   CHECKSUMS DIFFER {sums}"), flush=True)
print("relative to gosling, geometric mean: " + ", ".join(f"{c} {math.exp(statistics.mean(map(math.log, v))):.3f}" for c, v in ratio.items()))
