#!/usr/bin/env python3
"""Random structs, each updated by a `simd for` and by the same loop as a plain `for`: every byte must
agree, at every SIMD level. usage: fuzz_simd.py [seed] [structs]"""
import os, pathlib, random, subprocess, sys
ROOT = pathlib.Path(__file__).resolve().parent
seed = int(sys.argv[1]) if len(sys.argv) > 1 else 1; count = int(sys.argv[2]) if len(sys.argv) > 2 else 6
R = random.Random(seed); src = ["import std;"]; main = []
for k in range(count):
    n = R.randint(1, 9)
    fs = [(f"f{i}", R.choice(["f32"] * 6 + ["i32"] * 4 + (["u8", "u16", "f64"] if R.random() < .3 else []))) for i in range(n)]
    src.append(f"struct S{k} {{ " + ", ".join(f"{a}: {t}" for a, t in fs) + " }")
    wide = [f for f in fs if f[1] in ("f32", "i32")] or None
    if not wide: continue
    body = []
    for a, t in R.sample(wide, R.randint(1, len(wide))):
        b = R.choice([f for f in wide if f[1] == t])[0]; c = R.choice([f for f in wide if f[1] == t])[0]
        e = f"p.{b} * 0.5 + p.{c}" if t == "f32" else f"(p.{b} ^ p.{c}) + 3"
        s = f"p.{a} = {e};"
        if R.random() < .3: s = f"if p.{b} > {'2.0' if t == 'f32' else '9'} {{ {s} }}"
        body.append(s)
    for kind in ("simd for", "for"):
        nm = "v" if kind != "for" else "s"
        src.append(f"fn {nm}{k}(ps: S{k}[:]) {{ {kind} &p in ps {{ {' '.join(body)} }} }}")
    vals = ", ".join({"f32": f"i * {i + 1} * 0.25 - 7", "f64": "i * 1.5", "i32": f"(i * {7 * i + 3} % 101 - 40) as i32",
                      "u8": "(i % 251) as u8", "u16": "(i % 65521) as u16"}[t] for i, (a, t) in enumerate(fs))
    same = " && ".join(f"a[i].{f} == b[i].{f}" for f, _ in fs)
    src.append(f"fn t{k}(n: i64) {{ var a: S{k}[>..] = []; var b: S{k}[>..] = []; "
                f"for i in n {{ a.push(S{k} {{ {vals} }}); b.push(S{k} {{ {vals} }}); }} "
                f"for r in 3 {{ v{k}(a); s{k}(b); }} for i in n {{ if !({same}) {{ print(\"S{k} differs at \", i, \" of \", n); bad++; }} }} }}")
    main.append(f"for n in [0, 1, 3, 4, 7, 8, 9, 15, 16, 17, 31, 33, 64, 100] {{ t{k}(n); }}")
src.append("var bad = 0;\nfn main() {\n" + "\n".join(main) + "\nprint(\"bad \", bad); }")
W = pathlib.Path("/tmp/gosling-fuzz"); (W / "src").mkdir(parents=True, exist_ok=True)
(W / "f.goose").write_text("\n".join(src))
(W / "Cargo.toml").write_text(f'[package]\nname="f"\nversion="0.0.0"\nedition="2021"\n[dependencies]\ngosling={{path="{ROOT}/gosling"}}\n[workspace]\n')
rs = subprocess.run([ROOT / "target/release/gosling", "--main", W / "f.goose"], capture_output=True, text=True)
if rs.returncode: sys.exit(rs.stderr[:3000])
(W / "src/g.rs").write_text(rs.stdout); (W / "src/main.rs").write_text("mod g;\nfn main() { g::main() }\n")
T = os.environ.get("TARGET", "")  # and RUNNER, as for corpus.py
subprocess.run(["cargo", "build", "-q", *(["--target", T] if T else []), *os.environ.get("PROFILE", "--release").split()], cwd=W, check=True)
exe = W / "target" / T / ("release" if "release" in os.environ.get("PROFILE", "--release") else "debug") / "f"
ok = True
for l in "0" if T.startswith("aarch64") else "012":
    o = subprocess.run([*os.environ.get("RUNNER", "").split(), exe], capture_output=True, text=True, env={**os.environ, "GOSLING_SIMD": l})
    last = (o.stdout.strip().split("\n") or [""])[-1]
    print(f"seed {seed} level {l}: {last} {o.stderr[-300:]}", "" if last == "bad 0" else o.stdout[:500]); ok &= last == "bad 0"
print("struct groups transposed:", rs.stdout.count("let __base"))
sys.exit(not ok)
