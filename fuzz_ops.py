#!/usr/bin/env python3
"""Every operation Goose has lanes for, at every pair of types, on numbers at the edges: a `simd for`
has to give what a plain `for` does. usage: fuzz_ops.py [--target TRIPLE], with RUNNER as for corpus.py"""
import os, pathlib, re, shutil, subprocess, sys, tempfile
ROOT = pathlib.Path(__file__).resolve().parent
target = sys.argv[sys.argv.index("--target") + 1] if "--target" in sys.argv else None
I = ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64"]; F = ["f32", "f64"]; T = I + F
bits = {t: int(t[1:]) for t in T}
tests = []; src = ["import std;", "import math;", "var bad = 0;", "var ran = 0;"]
def edge(t):
    b = bits[t]
    if t[0] == "f":
        big = ["2147483647.0", "-2147483648.0", "2147483648.0", "4294967295.0", "9007199254740993.0", "-9223372036854775808.0", "9223372036854774784.0"]
        return ["0.0", "-0.0", "0.5", "-0.5", "1.5", "2.5", "-2.5", "0.99999", "-1.0", "3.0", "255.7", "-129.2", "8388607.5", "8388609.0", "1.0e9", "-1.0e9", "16777217.0"] + big
    if t[0] == "u": return [str(x) for x in (0, 1, 2, 3, 7, 10, 100, 2**(b-1) - 1, 2**(b-1), 2**(b-1) + 1, 2**b - 2, 2**b - 1, 2**b // 3)]
    return [str(x) for x in (0, 1, -1, 2, -2, 3, 7, -7, 10, 100, -100, 2**(b-1) - 1, -2**(b-1) + 1, 2**(b-1) // 3, -2**(b-1) // 5)] 
for t in T:
    v = edge(t)
    src.append(f"let xs_{t}: {t}[{len(v)}] = [{', '.join(v)}];")
    src.append(f"fn in_{t}(n: i64, k: i64) -> {t}[>..] {{ var r: {t}[>..] = []; for i in n {{ r.push(xs_{t}[(i * k + i / 3) % {len(v)}]); }} return r; }}")
n = 0
def add(a, r, e, b=None, how="=="):
    global n
    n += 1; b = b or a; mine = []; tests.append(mine)
    for kind, nm in (("simd for", "v"), ("for", "s")):
        mine.append(f"fn {nm}{n}(o: distinct {r}[:], a: const {a}[:], b: const {b}[:]) {{ assert(o.len == a.len && b.len == a.len); {kind} x, i in a {{ let y = b[i]; o[i] = {e}; }} }}")
    same = "(p[i] == q[i])" if r[0] != "f" else "(p[i] == q[i] || (p[i] != p[i] && q[i] != q[i]))"
    mine.append(f"fn t{n}(n: i64) {{ let a = in_{a}(n, 1); let b = in_{b}(n, 5); var p: {r}[>..] = []; var q: {r}[>..] = []; p.resize(n, {'0.0' if r[0] == 'f' else '0'}); q.resize(n, {'0.0' if r[0] == 'f' else '0'}); "
               f"v{n}(p, a, b); s{n}(q, a, b); ran++; for i in n {{ if !{same} {{ if bad < 40 {{ print(\"{a} {b} -> {r}: {e.replace(chr(34), '')}  x=\", a[i], \" y=\", b[i], \" simd \", p[i], \" plain \", q[i]); }} bad++; }} }} }}")
def cast(e, r): return f"(({e}) as! {r})"
for a in T:
    for r in T:
        if a == r: continue
        # A float out of range of what it is cast to aborts or wraps alike in both; `as!` checks nothing.
        add(a, r, cast("x", r))
for a in I:
    m = bits[a] - 1
    add(a, a, cast("x + y", a)); add(a, a, cast("x - y", a)); add(a, a, cast("x * y", a))
    add(a, a, cast(f"x << (y & {m})", a)); add(a, a, cast(f"x >> (y & {m})", a)); add(a, a, cast("x << 3", a)); add(a, a, cast("x >> 2", a))
    add(a, a, cast("(x & y) ^ (x | ~y)", a))
    for d in (1, 2, 3, 7, 10, 16, 100, 127): add(a, a, cast(f"x / {d}", a)); add(a, a, cast(f"x % {d}", a))
    if a[0] == "i":
        for d in (-3, -16): add(a, a, cast(f"x / {d}", a)); add(a, a, cast(f"x % {d}", a))
        add(a, a, cast("-x", a)); add(a, a, cast("abs(x)", a))
    if bits[a] == 32: add(a, a, cast("x / 1000003", a)); add(a, a, cast("x % 641", a))
for a in T:
    for op in ("<", "<=", ">", ">=", "==", "!="):
        add(a, "i32", f"if x {op} y {{ 7 }} else {{ -9 }}"); add(a, a, f"if x {op} y {{ x }} else {{ y }}")
        add(a, "u8", f"if x {op} y && !(y == x) || x > y {{ 1 }} else {{ 0 }}")
    add(a, "i64", "if x < y { i } else { -i }"); add(a, "f64", "if x < y { 0.5 } else { i * 1.5 }")
    add(a, a, "min(x, y)"); add(a, a, "max(x, y)")
for a in F:
    for e in ("x + y", "x - y", "x * y", "x / (y * y + 1.0)", "-x", "x * 0.1 + y * 0.3"): add(a, a, e)
    for f in ("floor", "ceil", "trunc", "abs"): add(a, a, f"{f}(x)")
    add(a, a, "sqrt(x * x)")
# In batches, each a program: rustc would take many GB over all of it at once.
W = pathlib.Path(tempfile.gettempdir()) / "gosling-ops"; shutil.rmtree(W / "src", ignore_errors=True); (W / "src/bin").mkdir(parents=True)
SIZE = 45; batches = [range(k, min(k + SIZE, n)) for k in range(0, n, SIZE)]
for k, batch in enumerate(batches):
    body = "\n".join(f"    for n in [0, 1, 2, 3, 5, 8, 16, 31, 67] {{ t{i + 1}(n); }}" for i in batch)
    text = src + [l for i in batch for l in tests[i]] + [f"fn main() {{\n{body}\n    print(\"ran \", ran, \", bad \", bad);\n}}"]
    (W / f"{k}.goose").write_text("\n".join(text))
    rs = subprocess.run([ROOT / "target/release/gosling", "--main", W / f"{k}.goose"], capture_output=True, text=True)
    if rs.returncode: sys.exit(rs.stderr[:3000])
    (W / f"src/g{k}.rs").write_text(rs.stdout); (W / f"src/bin/b{k}.rs").write_text(f'#[path = "../g{k}.rs"] mod g;\nfn main() {{ g::main() }}\n')
(W / "Cargo.toml").write_text(f'[package]\nname="f"\nversion="0.0.0"\nedition="2021"\n[dependencies]\ngosling={{path="{ROOT}/gosling"}}\n[profile.release]\nopt-level=1\n[workspace]\n')
subprocess.run(["cargo", "build", "-q", "-j2", "--release", *(["--target", target] if target else [])], cwd=W, check=True)
D = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", W / "target")) / (target or "") / "release"
ok = True
for l in "0" if target and "x86_64" not in target else "012":
    ran = bad = 0
    for k in range(len(batches)):
        exe = D / f"b{k}{'.exe' if 'windows' in (target or '') else ''}"
        o = subprocess.run([*os.environ.get("RUNNER", "").split(), exe], capture_output=True, text=True, env={**os.environ, "GOSLING_SIMD": l})
        out = o.stdout.strip().split("\n"); m = re.fullmatch(r"ran (\d+), bad (\d+)", out[-1])
        if not m: print(f"program {k} failed:", o.stderr[-400:]); bad += 1; continue
        ran += int(m[1]); bad += int(m[2])
        if m[2] != "0": print("\n".join(out[:12]))
    print(f"level {l}: {ran} loops of {n} kinds, {bad} wrong"); ok &= not bad
sys.exit(not ok)
