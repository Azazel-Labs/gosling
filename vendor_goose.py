#!/usr/bin/env python3
"""Replaces gosling-goose/goose with the parts of a Goose checkout that its compiler is built from.
usage: vendor_goose.py <goose checkout>. Run vendor_runtime.py with the new compiler next."""
import pathlib, shutil, sys
src = pathlib.Path(sys.argv[1]); out = pathlib.Path(__file__).parent / "gosling-goose/goose"
shutil.rmtree(out, ignore_errors=True); (out / "src").mkdir(parents=True)
for f in sorted(src.glob("src/*.h")) + sorted(src.glob("src/*.cpp")): shutil.copy(f, out / "src")
shutil.copytree(src / "stdlib", out / "stdlib"); shutil.copy(src / "LICENSE", out)
shutil.copytree(src / "third_party/subprocess", out / "third_party/subprocess")
