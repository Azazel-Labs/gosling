#!/usr/bin/env python3
"""Runs Goose's own test programs, translated by gosling, against Goose's expected output.
usage: corpus.py <goose checkout> [--release] [--target TRIPLE]
For another platform's programs, RUNNER is the command that runs them, such as wine64."""
import argparse, glob, os, pathlib, re, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
ROOT = pathlib.Path(__file__).resolve().parent
a = argparse.ArgumentParser(); a.add_argument("goose"); a.add_argument("--release", action="store_true"); a.add_argument("--target")
A = a.parse_args(); GOOSE = pathlib.Path(A.goose).resolve(); RUNNER = os.environ.get("RUNNER", "").split()
OUT = os.path.join(tempfile.gettempdir(), "gosling-corpus"); T = f"{GOOSE}/test"
FLAGS = ["--release"] * A.release + ["--target", A.target] * bool(A.target)
EXE = ".exe" if "windows" in (A.target or sys.platform.replace("win32", "windows")) else ""
subprocess.run(["cargo", "run", "-q", "--release", "-p", "gosling-codegen", "--example", "corpus", "--",
                GOOSE, OUT, ROOT / "gosling"], check=True, cwd=ROOT)
subprocess.run(["cargo", "build", "-q", "-j1", *FLAGS], check=True, cwd=OUT)
D = f"{os.environ.get('CARGO_TARGET_DIR', OUT + '/target')}/{A.target or ''}/{'release' if A.release else 'debug'}"
where = {m: f"{D}/{os.path.basename(b)[:-3]}{EXE}" for b in glob.glob(OUT + "/src/bin/*.rs")
         for m in re.findall(r"mod t_(\w+);", open(b).read())}
def one(s):
    # A program with per-CPU versions of its functions runs once in each this CPU has.
    levels = "012" if "_simd1" in open(f"{OUT}/src/t_{s}.rs").read() else "2"
    for l in levels:
        why = at_level(s, l)
        if why: return s, why + (f" (SIMD level {l})" if len(levels) > 1 else "")
    return s, None
def at_level(s, level):
    exp = open(f"{T}/expected/{s}.out", "rb").read().replace(b"\r\n", b"\n").strip()
    aborts = os.path.exists(f"{T}/expected/{s}.aborts")
    d = f"{OUT}/run/{s}"; os.makedirs(d, exist_ok=True)
    try: r = subprocess.run([*RUNNER, where[s], s], cwd=d, capture_output=True, timeout=240, stdin=subprocess.DEVNULL,
                           env={**os.environ, "GOSLING_SIMD": level})
    except subprocess.TimeoutExpired: return "timed out"
    err = r.stderr.decode(errors="replace")
    if r.stdout.replace(b"\r\n", b"\n").strip() != exp: return "output differs"
    if (r.returncode != 0) != aborts: return f"exit code {r.returncode}"
    e = f"{T}/expected/{s}.stderr"
    if os.path.exists(e):
        want = [l.replace("goose runtime error: ", "") for l in open(e).read().split("\n") if l.strip()]
        if any(w not in err for w in want): return "error text differs: " + err.strip()[:200]
    return None
with ThreadPoolExecutor(os.cpu_count()) as p: res = list(p.map(one, sorted(where)))
bad = [r for r in res if r[1]]
print(f"{len(res) - len(bad)} of {len(res)} match")
for s, why in bad: print(f"  {s}: {why}")
