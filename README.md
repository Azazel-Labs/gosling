# gosling: Goose inside Rust

```rust
gosling::goose! {
    struct Item  { sku: u8[varint], qty: varint, cents: varint }
    struct Order { id: varint, customer: u8[varint], items: Item[varint] }

    var book: Order[>..] = [];

    export fn add(id: i64, customer: const u8[:]) {
        book.push(Order { id: id, customer: customer, items: [Item { sku: "SKU-7", qty: 1, cents: 500 }] });
    }
    export fn revenue() -> i64 {
        var t = 0;
        for o in book { for i in o.items { t += i.qty * i.cents; } }
        t
    }
}

add(1001, "alice");              // plain safe Rust functions
assert_eq!(revenue(), 500);
```

As above there is one book for each Rust thread. With a name in front, each is an object of its own:

```rust
gosling::goose! {
    pub struct Book;             // this line is Rust's, the rest is Goose
    var ids: i64[>..] = [];
    export fn add(id: i64) { ids.push(id); }
    export fn all() -> const i64[:] { ids }
}

let (mut a, mut b) = (Book::new(), Book::new());
a.add(1001);
assert_eq!((a.all().len(), b.all().len()), (1, 0));
std::thread::spawn(move || a.add(1002));   // and can go wherever it is needed
```

`goose_file!("src/orders.goose")` does the same for a file (path relative to the crate root), which
may import its neighbours, and `goose_file!(pub struct Book = "src/orders.goose")` as an object. Goose compile errors appear as rustc errors on the token at fault.

## Setup

    [dependencies]
    gosling = { git = "https://github.com/Azazel-Labs/gosling" }

That is all, on Linux, macOS and Windows, given the C++ compiler that Rust or its crates mostly want anyway:

| | |
|---|---|
| Linux | `apt install g++`, `dnf install gcc-c++`... (gcc 11 or clang 14, or later) |
| macOS | `xcode-select --install` |
| Windows | Visual Studio 2022 or its Build Tools, with "Desktop development with C++"; or MinGW with the `-gnu` toolchain |

The first build also builds Goose's own compiler, whose source is included: about a minute, once per
machine, kept in the user's cache directory (`GOSLING_HOME` puts it elsewhere).

**To spare others that**: `mkdir gosling-cache` in your crate, build, and commit the directory. Then
`gosling = { ..., default-features = false }` leaves Goose out and builds from the generated Rust in there,
which is the same for every system and processor. That takes no C or C++ compiler: it is all Rust. Files are named by content, so delete the directory and rebuild now and then to drop old ones.

## How it works

    Goose  --goose-->  C  --gosling-->  Rust  --rustc-->

The real Goose compiler does the type and lifetime checks, data stacks, in-place construction and
bounds-check removal, so its layouts and algorithms arrive intact. gosling translates the C it writes to
Rust, with a translator made for just that (`gosling-codegen/src/c`), makes program state per-thread, turns
aborts into panics, and optimises: see "Where the speed comes from". The runtime that Goose has in C is here in
Rust (`gosling/src/runtime`), so there is no C in the finished program. A `simd for` keeps the vector code
Goose writes for it: on x86-64 (Intel and AMD alike) at SSE2, AVX2 and AVX-512, and the CPU picks at run
time as in a Goose program (`GOSLING_SIMD=0` or `1` caps the level, for testing); on ARM64 in NEON. On other
processors it is a plain loop for LLVM to vectorise. `target/release/gosling file.goose` prints the result.

## What crosses the boundary

| Goose | Rust |
|---|---|
| `i8`..`u64`, `f32`, `f64`, `bool`, fixed arrays `T[k]` | the same |
| structs and enums of these, enums with data included | a Rust struct or enum of the same name |
| `const u8[:]` | `impl AsRef<[u8]>`: `&str`, `String`, `&[u8]`... |
| `const T[:]` / `T[:]` | `&[T]` / `&mut [T]` |
| `const T&` / `T&` | `&T` / `&mut T` |
| `const T?` | `Option<T>` |
| `T?` | `Option<&mut T>` |
| `const T[:]?` / `T[:]?` | `Option<&[T]>` / `Option<&mut [T]>` |
| result `T[>..]`, `const T[:]` or another array | `Vec<T>`, copied once; of an object `View<T>`, not copied |
| result `T?` / `const T[:]?` | `Option<T>` / `Option` of the above |

```rust
gosling::goose! {
    enum Event { Tick, Log { code: i32 } }
    export fn parse(text: const u8[:]) -> Event[>..] { ... }
}
for e in parse("...") { match e { Event::Tick => ..., Event::Log { code } => ... } }
```

Slices are passed without copying, except slices of enums with data (and structs holding those),
which are converted each way. Array results are a gosling addition: Goose itself cannot export them.

**A `View` is a result where Goose has it.** It borrows the object, so rustc sees to it that you are done with it
before the next call. It has `iter()`, `get(i)`, `len()`, `to_vec()` and `to_slice()`, and one of bytes is a `&[u8]`. Elements
come out by value, since Goose does not align them. A result that is not in the object's own memory, such as a
slice of an argument, is copied, as Rust could not know how long it is good for.

Refused at the boundary: range-typed integers (Goose trusts them unchecked, so safe Rust must not be
able to make them up), optionals inside a struct or an array, and variable-size values other than an array
result. Use them freely inside. An `extern fn` in the block binds to a `#[unsafe(no_mangle)] extern "C-unwind" fn`
you define in Rust.

## Semantics to know

* **Each Rust thread has its own instance** of a block's globals, freed when the thread ends. That is
  what makes the functions safe to call from anywhere, in parallel, without locks.
* **Or each object has**, freed when it is dropped. Objects are `Send` and their methods take `&mut self`; to share one,
  put it in a `Mutex`. Each costs some address space (2 GB for each of its data stacks, of which it uses what it touches):
  thousands at once are fine, millions are not.
* **A failed check is a Rust panic** with the Goose line. That block's globals start afresh after it.
* Integer overflow wraps in every profile, as in a Goose release build.
* **Workers and queues belong to an instance too.** Workers are real threads. When the Rust thread that
  started them ends, or its block panics, workers waiting on a queue stop. A check that fails in a worker
  panics in the caller, at its next wait on a queue or when the call returns.
* **`par for` runs on Goose's thread pool**, one per process. It leaves two or more cores to others, so on
  a small machine it may have no helpers and run in order; `GOOSE_THREADS=n` sets the number of threads.
  With the feature `rayon` it runs on [rayon](https://docs.rs/rayon)'s threads, for a program that uses those anyway. That is
  as fast for long loops, and 10 to 15 microseconds slower to start each.
* Growing one data stack past 2 GB ends the process, as it does in Goose.

## Bits by a mask

Goose has no word for x86's `pdep` and `pext`, which take many fields out of a number, or put them in, at once. gosling has:

```rust
extern pure fn deposit(x: u64, mask: u64) -> u64 = "gosling_deposit";
extern pure fn extract(x: u64, mask: u64) -> u64 = "gosling_extract";
extern pure fn fast_deposit() -> bool = "gosling_fast_deposit";
```

In the AVX2 and AVX-512 versions of a `simd fn` they are those instructions. Elsewhere they are a loop over the mask's
bits. `fast_deposit()` says whether a `simd fn` called now gets the instructions, and on a processor where they are fast: AMD's
before Zen 3 have them, but slow. Where it says no, do without them.

## Safety

The functions and methods you call are safe Rust. Behind them is generated code, nearly all of it `unsafe`: raw pointers,
with the checks Goose puts in (bounds, division, overflow of its stacks) and without those it proves away. rustc does
not check that proof, so you trust Goose's compiler and gosling with it, as you trust any library with `unsafe` in it.
A mistake in either could be a memory error, in code that is given hostile input too. To make that less likely:

* bounds checks that Goose keeps are kept, and a failed one is a panic, not a read;
* what Rust passes in cannot be invalid: see "Refused at the boundary";
* [Miri](https://github.com/rust-lang/miri), which interprets a program and stops at undefined behavior, runs the tests,
  Goose's own test programs included: see "Correctness".

Nobody but its authors has reviewed gosling. Do not put it in front of the internet without a review of your own.

## Not supported

* `extern "lib" { }` blocks. Goose graphics, audio, physics and UI packages.
* 32-bit systems, but for WebAssembly: see "Platforms".

## Platforms

| | how it was tested |
|---|---|
| Linux, x86-64 | everything, on a real machine |
| Linux, ARM64 | the tests and Goose's 963 programs, in an emulator (QEMU) |
| Windows, x86-64, `-gnu` | the same in Wine, with the real Windows `cargo` and `rustc` and Goose's compiler built there |
| Windows, `-msvc` | the tests, on GitHub's machines |
| macOS, ARM64 and x86-64 | the tests, on GitHub's machines |
| WebAssembly (`wasm32-unknown-unknown`) | one program, [goosedown](https://github.com/Azazel-Labs/goosedown), in Node |

[`.github/workflows/test.yml`](https://github.com/Azazel-Labs/gosling/actions/workflows/test.yml) runs the tests on real
Linux, Windows (`-msvc`) and Mac machines. All speeds below are from x86-64 Linux,
but for the section on ARM.

WebAssembly has no memory that cannot be touched, so nothing there ends a data stack that outgrows its 8 MB: it would
write over what comes after. Programs therefore refuse to start there unless you say, with gosling's feature
`unguarded-stacks`, that yours never grows that far, whatever it is given. Arrays of a fixed size and no deep recursion
are enough for that.

Programs recurse on the stack of the Rust thread that calls them. On Windows that is 1 MB for the main
thread, against 8 MB elsewhere, so give deep recursion a thread with a bigger `stack_size`.

## Measured

2-core AVX-512 cloud VM; rustc 1.100, clang 18, gcc 13. Rows move by 10% or more with where memory and
code happen to land, `tree` and `scene` most of all, so figures are medians of runs in random order, each
from a fresh copy of the program.

### Against ordinary Rust

`compare.py <goose checkout>`: the same work three ways, one thread, outputs checked to be equal.

**16 general programs**, Goose's own benchmarks. "Ordinary Rust" is the everyday version in Goose's
repo (`Vec<String>`, `Box` trees, `Vec<Vec>`, `HashMap`), written by Goose's author, not by us.
Median of 13 runs, ms:

| | ordinary Rust | Goose, clang | Goose, gcc | gosling | Rust / gosling |
|---|---|---|---|---|---|
| bintrees | 714 | 102 | 86 | 68 | 11x |
| words | 1102 | 383 | 398 | 329 | 3.4x |
| lru | 1069 | 403 | 445 | 336 | 3.2x |
| interp | 32 | 13.3 | 11.3 | 11.2 | 2.9x |
| sexp | 2100 | 892 | 855 | 847 | 2.5x |
| scene | 205 | 94 | 155 | 90 | 2.3x |
| respond | 465 | 240 | 222 | 232 | 2.0x |
| tree | 179 | 95 | 97 | 91 | 2.0x |
| strlist | 298 | 161 | 162 | 154 | 1.9x |
| records | 348 | 215 | 183 | 180 | 1.9x |
| calc | 405 | 245 | 235 | 211 | 1.9x |
| push | 98 | 99 | 102 | 87 | 1.1x |
| sum | 161 | 153 | 147 | 143 | 1.1x |
| blur | 41 | 36 | 134 | 37 | 1.1x |
| particles | 369 | 361 | 431 | 344 | 1.1x |
| graph | 547 | 1332 | 1282 | 1104 | **0.5x** |
| **mean** (geometric) | 1.94 | 1.12 | 1.23 | 1.00 | |

Peak memory: ordinary Rust 1.42 times gosling's, native Goose 0.98. Lines of code: about the same.

What decides it is allocation. Programs that build many small things win by 2 to 10 times; loops over
flat arrays tie. `graph` loses: the Goose program links its edges, `Vec<Vec>` keeps each vertex's
together. With edges stored flat in both, gosling takes 183 ms and Rust 227. `respond` is 5% behind Goose with gcc in this
simple form; the streaming form of it, in `bench.py`, is level.

Hand-tuned Rust (arenas, borrowed strings, custom hash tables; `bench.py` takes the best of each)
closes most of the gap, to 1.31 times gosling's time.

**9 number-crunching kernels.** Goose's `simd for` against `compare/`, which we wrote: plain safe Rust with
iterators and no intrinsics. Same output bit for bit. ms, measured with 0.5 (0.6 is within noise of it):

| | ordinary Rust | same, `target-cpu=native` | Goose, clang | Goose, gcc | gosling | Rust / gosling |
|---|---|---|---|---|---|---|
| noise | 259 | 182 | 102 | 15.2 | 14.7 | 18x |
| aobench | 282 | 282 | 34 | 35 | 33 | 8.4x |
| mandelbrot | 182 | 181 | 24.1 | 22.4 | 22.2 | 8.2x |
| volume | 322 | 203 | 88 | 47 | 46 | 7.0x |
| options | 156 | 168 | 37 | 37 | 37 | 4.2x |
| rayhit | 107 | 105 | 38 | 32 | 27.6 | 3.9x |
| branchy | 88 | 87 | 29.6 | 28.7 | 27.3 | 3.2x |
| particles | 109 | 114 | 139 | 123 | 37 | 3.0x |
| stencil | 95 | 61 | 56 | 56 | 54 | 1.8x |
| **mean** (geometric) | 5.10 | 4.48 | 1.64 | 1.19 | 1.00 | |

rustc keeps most loops that branch, or have loops in them, one element at a time. This VM has AVX-512;
held to AVX2 gosling is 3.2 times as fast as ordinary Rust here, and at plain SSE2 1.7 times. Rust with
hand-written SIMD would do far better than these rows.

### Against native Goose

`bench.py` takes the best variant of each of the 16 programs per language, and calls a row faster or slower only
where that is more than noise (11 runs each, 95%):

| gosling is | against Goose, clang | against Goose, gcc | against the best Rust |
|---|---|---|---|
| faster | 12 | 12 | 15 |
| level | 4: `sum`, `tree`, `graph`, `respond` | 4: `sum`, `tree`, `sexp`, `respond` | 1: `sum` |
| slower | 0 | 0 | 0 |
| their time, gosling = 1 | 1.11 | 1.20 | 1.31 |

The smallest lead is 2%: `records` over gcc. Which rows are level and which just ahead changes a little from run to
run; the table before this one is from 0.7.

An array of a million numbers that an object returns is summed in place in 0.24 ms, against 0.88 ms by way of a `Vec`. A call of a method
costs what a call of a function does, 3 ns. To make, use and drop an object takes 11 microseconds.

`bench_simd.py`, 11 kernels: Goose with clang 1.53, with gcc 1.16. `options` is level, the rest are faster.
`par for` on two threads: level with native.

### On ARM

We had no ARM machine, so these are not times. They are the instructions each program runs, counted by an
emulator, for the 11 kernels; Goose built with clang 18 and gcc 13 for ARM64. Less is better, and a program
that runs fewer instructions is not always faster by as much.

| gosling = 1 | Goose, clang | Goose, gcc | gosling 0.7 |
|---|---|---|---|
| mean (geometric) | 1.10 | 1.75 | 1.86 |

gosling runs fewer than clang's in 8 of 11; more in `noise`, `options` (5 to 8%), and more than gcc's in `stencil` (6%).
LLVM's model of Apple's M1 has the main loops about level with clang's or a little ahead on average, and well
ahead of gcc's.

### Correctness

`corpus.py`: all 963 of Goose's test programs with expected output (its syntax, package and device
suites aside) translate, and 959 match, unoptimised and at opt-level 3, those with SIMD at all three CPU
levels, and as objects that one thread makes, another runs and a third drops. The other four word an error differently:
three a stack overflow, as Rust does. ARM64 gives the same (in QEMU 9.2; QEMU 8.2 crashes on one). In Wine three
more go wrong for faults of Wine's: it loses register `xmm16` when a program catches a page fault (two programs), and
ends only the thread, not the process, when a stack overflows, so that others wait for it. C or Rust programs without
Goose show both.

Under Miri, 919 of the 963 run through, and in none does it find undefined behavior. 28 of the others were too slow
for it, 14 call something it does not have, one needs the real stacks, and one prints sines, which Miri makes a little
wrong on purpose. Miri runs the SSE2 versions of a `simd for` only: the AVX2, AVX-512 and NEON ones are compared, but not
checked in this way.

`fuzz_simd.py`: random structs through a `simd for` and a plain `for`, every byte compared, at all
three levels, and in NEON. `fuzz_ops.py`: every operation Goose has lanes for, 552 loops over pairs of types and numbers at
the edges, against the plain loop.

## Where the speed comes from

What Goose does (in-place construction, inline variable-size data, bounds checks removed) arrives with
the C. On top of that gosling:

* loads and stores neighbouring struct fields in a `simd for` by transposing, not lane by lane;
* keeps AVX-512 masks in mask registers and orders them so that a loop does not wait on them;
* takes `x % constant` in one step where C divides and then corrects the sign, which made up a tenth of the
  time of an interpreter;
* multiplies small matrices in flat arrays a row at a time, after a look whether the result overlaps them.
  Every sum is made in the same order, so results are the same to the bit;
* makes constants of globals that never change, which LLVM would otherwise reload after every store;
* inlines small recursive functions into themselves a few levels, as gcc does and LLVM does not;
* reads and writes a `varint`, and copies a short string, without branches on the length, which the CPU
  cannot guess;
* says Goose's lane code in ARM64's own instructions, where Goose has it only for x86 (`arm.rs`, `neon.rs`);
* turns small matches on enum tags into comparisons, as gcc does, where LLVM makes jump tables;
* asks Linux for 2 MB pages for the part of a data stack past its first few hundred KB. A stack that
  big may use up to 2 MB more memory. `GOSLING_SMALL_PAGES=1` in the environment turns it off.

LLVM also unrolls loops over short strings, which gcc does not and which costs a few percent in programs like
`respond` and `sexp`. That is a setting of the whole build, so it is yours to try, in `.cargo/config.toml`:
`rustflags = ["-C", "llvm-args=-unroll-runtime=false"]`.

## Changes

0.9: objects, `pub struct Book;`, with results that are not copied. Goose's runtime in Rust, so no C compiler is needed
without the feature `goose`, and no C is in the result. Writing out a float is 4 times as fast. `par for` on rayon if wanted.
Miri: it found three reads and writes that promised rustc an alignment they did not have, and short copies that
rustc could have taken to be of numbers when they had pointers in them. No program was seen to go wrong by them.
An export with the name of a variable of gosling's own, such as `fill`, now compiles.

0.8: optionals as arguments and results. `simd for` in NEON on ARM64. `floor`, `ceil` and `trunc` are an instruction
where the processor has one.

0.7: macOS and Windows. No setup: Goose's compiler comes along and builds itself, and gosling's own translator
does what took c2rust and LLVM. Generated Rust is the same for every platform, and names files relative to the crate.

0.6: level with or faster than native Goose and hand-tuned Rust on every program of `bench.py`: `%` by constants,
small matrix products, cheaper float to integer conversion, small functions inlined.

0.5: `varint`s and short copies without unpredictable branches; recursion inlined deeper where that pays and
not at all where a step does real work; `bench.py` tells a lead from noise.

0.4: Goose's threads, queues and `par for`; constant globals; the comparison with ordinary Rust.

0.3: the rest of the list above. Faster than native Goose overall, not just level with it.

0.2: enums, and structs holding them, cross the boundary; array results as `Vec`; Goose's own SIMD
code instead of autovectorisation; globals and stacks directly in thread-local storage. Fixes: a
division under a condition could be miscompiled when building with AVX-512 enabled (an LLVM bug
Goose guards against, whose guard 0.1 dropped); large nested expressions could hang the build.

## Files

`compare.py` and `compare/` the comparison with ordinary Rust, `gosling` the crate you use, `gosling-macros` the macros, `gosling-codegen` the pipeline,
`gosling-goose` Goose's compiler,
`vendor_goose.py`, `vendor_runtime.py` and `vendor_intrinsics.py` renew the parts taken from Goose and Rust.
Apache-2.0; the compiler and runtime are Goose's (see NOTICE).
