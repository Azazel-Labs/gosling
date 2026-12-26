use gosling::{goose, goose_file};
use std::panic::{catch_unwind, AssertUnwindSafe};

goose! {
    import std;

    struct Item { sku: u8[varint], qty: varint }   // stored inline, no pointers
    struct Vec2 { x: f32, y: f32 }
    struct Mixed { tag: u8, value: i64, ids: u16[3] }

    enum Event {
        Tick,
        Move { id: i32, dx: i16 },
        Say { id: i32, text: u8[varint] },
    }

    export fn total(xs: const i32[:]) -> i64 {
        var s = 0;
        for x in xs { s += x; }
        s
    }

    export fn at(xs: const i32[:], i: i64) -> i32 { xs[i] }

    export fn prefixes(s: const u8[:]) -> i64 {
        var items: Item[>..] = [];
        for i in s.len { items.push(Item { sku: s[0..i], qty: i }); }
        var n = 0;
        for it in items { n += it.sku.len + it.qty; }
        n
    }

    // Variable-size enum values, packed end to end.
    export fn events(n: i64) -> i64 {
        var log: Event..[>..] = [];
        for i in n {
            if i % 3 == 0 { log.push(Event.Tick); }
            else if i % 3 == 1 { log.push(Event.Move { id: i as! i32, dx: 7 }); }
            else { log.push(Event.Say { id: i as! i32, text: "honk" }); }
        }
        var t = 0;
        for e in log {
            t += (match e { Tick => 1, Move m => m.id + m.dx, Say &s => s.id + s.text.len });
        }
        t
    }

    export fn scale(xs: f32[:], k: f32) { for &x in xs { x *= k; } }
    export fn step(ps: Vec2[:], v: const Vec2&) { for &p in ps { p.x += v.x; p.y += v.y; } }
    export fn mixed(m: Mixed) -> Mixed { Mixed { tag: m.tag + 1, value: m.value * 2, ids: [m.ids[2], m.ids[1], m.ids[0]] } }
    export fn bump(m: i64&) -> bool { m++; m > 10 }

    var calls = 0;
    var text: u8[>..<] = [];
    export fn remember(s: const u8[:]) -> i64 { calls++; text.append(s); calls }
    export fn recall() -> const u8[:] { text }
    export fn fail_after_growing() { text.append("garbage"); abort("on purpose"); }
}

#[test]
fn values() {
    assert_eq!(total(&[1, 2, 3, -10]), -4);
    assert_eq!(total(&[]), 0);
    assert_eq!(prefixes("goose honks"), 110);
    assert_eq!(events(6), 1 + 8 + 6 + 1 + 11 + 9);
    let mut xs = vec![1.0f32; 1000];
    scale(&mut xs, 2.5);
    assert!(xs.iter().all(|x| *x == 2.5));
    let mut ps = [Vec2 { x: 1.0, y: 2.0 }; 3];
    step(&mut ps, &Vec2 { x: 0.5, y: 0.25 });
    assert_eq!(ps[2], Vec2 { x: 1.5, y: 2.25 });
    let m = mixed(Mixed { tag: 1, value: 21, ids: [1, 2, 3] });
    assert_eq!((m.tag, { m.value }, { m.ids }), (2, 42, [3, 2, 1]));
    let mut n = 9;
    assert!(!bump(&mut n));
    assert!(bump(&mut n));
    assert_eq!(n, 11);
}

#[test]
fn failures_are_panics_with_rust_locations() {
    assert_eq!(at(&[5, 6], 1), 6);
    let e = catch_unwind(|| at(&[5, 6], 2)).unwrap_err();
    let msg = e.downcast_ref::<String>().unwrap();
    assert!(msg.contains("index 2 out of bounds (length 2)"), "{msg}");
    let line = include_str!("basic.rs").lines().position(|l| l.contains("export fn at(")).unwrap() + 1;
    assert!(msg.contains(&format!("basic.rs:{line}")), "{msg}");
    assert_eq!(at(&[5, 6], 0), 5); // usable again
}

#[test]
fn state_persists_and_resets_after_a_panic() {
    assert_eq!(remember("a"), 1);
    assert_eq!(remember("bc"), 2);
    assert_eq!(recall(), b"abc");
    assert!(catch_unwind(fail_after_growing).is_err());
    assert_eq!(recall(), b"");
    assert_eq!(remember("x"), 1);
}

#[test]
fn each_thread_has_its_own_instance() {
    std::thread::scope(|s| {
        for t in 0..16u8 {
            s.spawn(move || {
                for i in 1..=2000 {
                    assert_eq!(remember([b'a' + t]), i);
                }
                assert_eq!(recall(), vec![b'a' + t; 2000]);
                assert_eq!(events(300), events(300));
            });
        }
    });
}

#[test]
fn many_short_threads_give_their_memory_back() {
    for _ in 0..3000 {
        std::thread::spawn(|| assert_eq!(prefixes("abc"), 6)).join().unwrap();
    }
    // Elsewhere there is no such list, and running out of address space would have to do.
    #[cfg(target_os = "linux")]
    {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap().lines().count();
        assert!(maps < 2000, "{maps} mappings left");
    }
}

mod second {
    // A second program on the same threads, calling back into Rust.
    gosling::goose! {
        extern fn rust_square(x: i64) -> i64;
        export fn squares(n: i64) -> i64 {
            var xs: i64[>..] = [];
            for i in n { xs.push(rust_square(i)); }
            var t = 0;
            for x in xs { t += x; }
            t
        }
    }
    #[unsafe(no_mangle)]
    extern "C-unwind" fn rust_square(x: i64) -> i64 {
        if x == 100 {
            // Re-entering the block that is calling is refused, and harmless if caught.
            assert!(std::panic::catch_unwind(|| squares(1)).is_err());
        }
        if x == 1000 { panic!("from rust") }
        x * x + super::total(&[1, -1]) // another block is fine
    }
}

#[test]
fn two_blocks_and_callbacks() {
    assert_eq!(second::squares(200), (0..200).map(|x| x * x).sum::<i64>());
    let e = catch_unwind(AssertUnwindSafe(|| second::squares(2000))).unwrap_err();
    assert_eq!(e.downcast_ref::<&str>(), Some(&"from rust"));
    assert_eq!(second::squares(4), 14);
}

mod file {
    gosling::goose_file!("tests/goose/shapes.goose");
}
#[test]
fn a_file_that_imports_its_neighbour() {
    assert_eq!(file::area(3, 4), 24);
}
#[allow(unused)]
use goose_file as _;

mod values {
    gosling::goose! {
        enum Dir { North, East, South, West }
        struct V { x: f32, y: f32 }
        enum Shape { Dot, Circle { r: f64 }, Rect { w: f32, h: u16[2], d: Dir, v: V } }
        struct Placed { id: i32, shape: Shape }

        export fn turn(d: Dir) -> Dir { match d { North => Dir.East, East => Dir.South, South => Dir.West, West => Dir.North } }
        export fn count_dirs(ds: const Dir[:], d: Dir) -> i64 { var n = 0; for x in ds { if x == d { n++; } } n }
        export fn area(s: const Shape&) -> f64 { match s { Dot => 0.0, Circle c => c.r * c.r * 3.0, Rect r => r.w * r.h[1] } }
        export fn echo(s: Shape) -> Shape { s }
        export fn grow(ss: Shape[:]) {
            for &s in ss {
                let r = match s { Dot => 1.0, Circle c => c.r * 2.0, Rect => 0.0 };
                if r > 0.0 { s = Shape.Circle { r: r }; }
            }
        }

        export fn squares(n: i64) -> i32[>..] { var r: i32[>..] = []; for i in n { r.push((i * i) as! i32); } r }
        export fn honk(n: i64) -> u8[>..] { var s: u8[>..] = []; for i in n { s.append("honk "); } s }
        export fn tail(xs: const f64[:]) -> const f64[:] { xs[1..] }
        // A comment naming export fn place( must not confuse anything.
        export fn place(n: i32) -> Placed[>..] {
            var r: Placed[>..] = [];
            for i in n {
                r.push(Placed { id: i as! i32, shape: (if i % 2 == 0 { Shape.Dot } else { Shape.Rect { w: 1.5, h: [1, i as! u16], d: Dir.West, v: V { x: 1, y: 2 } } }) });
            }
            r
        }
        export fn bad(n: i64) -> i64[>..] { var r: i64[>..] = [1, 2]; r.push(r[n]); r }
    }
}

#[test]
fn enums_are_rust_enums() {
    use values::*;
    assert_eq!(turn(Dir::West), Dir::North);
    assert_eq!(count_dirs(&[Dir::East, Dir::West, Dir::East], Dir::East), 2);
    let rect = Shape::Rect { w: 2.0, h: [9, 4], d: Dir::South, v: V { x: 1.0, y: -1.0 } };
    assert_eq!(area(&rect), 8.0);
    for s in [Shape::Dot, Shape::Circle { r: 2.5 }, rect] {
        assert_eq!(echo(s), s);
    }
    let mut ss = [Shape::Dot, Shape::Circle { r: 3.0 }, rect];
    grow(&mut ss);
    assert_eq!(ss, [Shape::Circle { r: 1.0 }, Shape::Circle { r: 6.0 }, rect]);
}

#[test]
fn array_results_are_vecs() {
    use values::*;
    assert_eq!(squares(5), [0, 1, 4, 9, 16]);
    assert_eq!(squares(0), []);
    assert_eq!(squares(1_000_000).len(), 1_000_000);
    assert_eq!(honk(2), b"honk honk ");
    assert_eq!(tail(&[1.0, 2.0, 3.0]), [2.0, 3.0]);
    let p = place(3);
    assert_eq!((p[0].id, p[0].shape), (0, Shape::Dot));
    assert_eq!(p[1].shape, Shape::Rect { w: 1.5, h: [1, 1], d: Dir::West, v: V { x: 1.0, y: 2.0 } });
    let e = catch_unwind(|| bad(7)).unwrap_err();
    let line = include_str!("basic.rs").lines().position(|l| l.contains("export fn bad(")).unwrap() + 1;
    assert!(e.downcast_ref::<String>().unwrap().contains(&format!("basic.rs:{line}")));
    assert_eq!(bad(0), [1, 2, 1]);
    assert_eq!(file::table(3), [2, 4, 6]);
}

mod simd {
    gosling::goose! {
        simd fn kernel(out: distinct f32[:], a: const f32[:], b: const i32[:]) {
            assert(out.len == a.len && a.len == b.len);
            simd for i in out.len {
                var v = a[i] * 0.5 + b[i] as f32;
                if v > 10.0 { v = 10.0 - v; }
                out[i] = v;
            }
        }
        export fn run(a: const f32[:], b: const i32[:]) -> f32[>..] {
            var out: f32[>..] = [];
            out.resize(a.len, 0.0);
            kernel(out, a, b);
            out
        }
    }
}

#[test]
fn simd_matches_scalar_at_every_length() {
    for n in 0..200 {
        let a: Vec<f32> = (0..n).map(|i| i as f32 * 0.37 - 9.0).collect();
        let b: Vec<i32> = (0..n).map(|i| i * 7 % 23 - 5).collect();
        let want: Vec<f32> = a.iter().zip(&b).map(|(a, b)| { let v = a * 0.5 + *b as f32; if v > 10.0 { 10.0 - v } else { v } }).collect();
        assert_eq!(simd::run(&a, &b), want);
    }
}

mod globals {
    gosling::goose! {
        struct V { x: f32, y: f32 }
        let K = 3;
        let F = -0.25;
        let ORIGIN = V { 1.5, -2.5 };
        var fixed = 9;
        let LATE = later();
        var counter = 5;
        var moved = V { 1.0, 2.0 };
        fn later() -> i64 { K * 2 + fixed }
        fn bump(v: V&) { v.x += ORIGIN.x; v.y += ORIGIN.y; }
        export fn all() -> f64[>..] {
            counter += K;
            bump(moved);
            var r: f64[>..] = [];
            r.push(K as f64); r.push(F); r.push(LATE as f64); r.push(fixed as f64); r.push(counter as f64);
            r.push(moved.x as f64); r.push(moved.y as f64);
            r
        }
    }
}

#[test]
fn only_globals_that_never_change_are_constants() {
    assert_eq!(globals::all(), [3.0, -0.25, 15.0, 9.0, 8.0, 2.5, -0.5]);
    assert_eq!(globals::all(), [3.0, -0.25, 15.0, 9.0, 11.0, 4.0, -3.0]);
}

mod arithmetic {
    gosling::goose! {
        export fn rem64(x: i64) -> i64[8] { [x % 3, x % 7, x % 8, x % 10, x % 1000003, x % 4294967297, x % -7, x % 2] }
        export fn rem32(x: i32) -> i32[5] { [x % 3, x % 7, x % 60, x % 1000003, x % 16] }
        export fn rem8(x: i8) -> i8[3] { [x % 3, x % 7, x % 100] }
        export fn truncated(x: f64) -> i64 { x as! i64 }
        export fn digits(x: i64) -> const u8[:] { text.clear(); format_int(text, x); text }
        import std;
        var text: u8[>..] = [];
    }
}

#[test]
fn remainders_are_never_negative() {
    let mut r = 88172645463325252u64;
    let mut xs = vec![0, 1, -1, 6, 7, -7, -8, 1000003, -1000003, i64::MAX, i64::MIN, i64::MIN + 1];
    for i in 0..5000 {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        xs.push(r as i64 >> (i % 64));
    }
    for x in xs {
        assert_eq!(arithmetic::rem64(x), [3, 7, 8, 10, 1000003, 4294967297, -7, 2].map(|d| x.rem_euclid(d)), "{x}");
        let y = x as i32;
        assert_eq!(arithmetic::rem32(y), [3, 7, 60, 1000003, 16].map(|d| y.rem_euclid(d)), "{y}");
        let z = x as i8;
        assert_eq!(arithmetic::rem8(z), [3, 7, 100].map(|d| z.rem_euclid(d)), "{z}");
        assert_eq!(arithmetic::truncated(x as f64 / 3.0), (x as f64 / 3.0) as i64);
        assert_eq!(arithmetic::digits(x), x.to_string().into_bytes());
    }
}

mod matrices {
    gosling::goose! {
        struct M { odd: u8, a: f32[9], b: f32[9], w: f32[9] }
        struct D { odd: u8, a: f64[16], b: f64[16], w: f64[16] }
        fn rows(p: f32[9]&, q: f32[9]&, w: f32[9]&) {
            for i in 3 { for j in 3 { var s: f32 = 0.0; for k in 3 { s = s + p[i * 3 + k] * q[k * 3 + j]; } w[i * 3 + j] = s; } }
        }
        fn columns(p: f64[16]&, q: f64[16]&, w: f64[16]&) {
            for j in 4 { for i in 4 { var s: f64 = 0.0; for k in 4 { s = s + p[k * 4 + i] * q[j * 4 + k]; } w[j * 4 + i] = s; } }
        }
        fn columns_outside(p: f64[16]&, q: f64[16]&, w: f64[16]&) {
            for i in 4 { for j in 4 { var s: f64 = 0.0; for k in 4 { s = s + p[k * 4 + i] * q[j * 4 + k]; } w[j * 4 + i] = s; } }
        }
        // Not what it looks like: neither starts at zero, or is the sum of the whole.
        fn bias(p: f32[9]&, q: f32[9]&, w: f32[9]&) {
            for i in 3 { for j in 3 { var s: f32 = 1.0; for k in 3 { s = s + p[i * 3 + k] * q[k * 3 + j]; } w[i * 3 + j] = s; } }
        }
        fn running(p: f32[9]&, q: f32[9]&, w: f32[9]&) {
            var s: f32 = 0.0;
            for i in 3 { for j in 3 { for k in 3 { s = s + p[i * 3 + k] * q[k * 3 + j]; } w[i * 3 + j] = s; } }
        }
        export fn small(m: M&, how: i64) {
            if how == 0 { rows(m.a, m.b, m.w); }
            if how == 1 { rows(m.a, m.b, m.a); }
            if how == 2 { rows(m.a, m.b, m.b); }
            if how == 3 { rows(m.a, m.a, m.a); }
            if how == 4 { bias(m.a, m.b, m.w); }
            if how == 5 { running(m.a, m.b, m.w); }
        }
        export fn large(m: D&, how: i64) {
            if how == 0 { columns(m.a, m.b, m.w); }
            if how == 1 { columns(m.a, m.b, m.a); }
            if how == 2 { columns_outside(m.a, m.b, m.w); }
            if how == 3 { columns_outside(m.a, m.b, m.b); }
        }
    }
}

#[test]
fn matrix_products_are_the_loops_bit_for_bit() {
    use matrices::{D, M, large, small};
    let f = |i: usize| ((i * 37 + 11) % 101) as f64 * 0.37 - 15.1;
    for how in 0..6 {
        let arrays: [[f32; 9]; 3] = std::array::from_fn(|n| std::array::from_fn(|i| f(n * 9 + i) as f32));
        let mut m = M { odd: 1, a: arrays[0], b: arrays[1], w: arrays[2] };
        small(&mut m, how);
        let (mut v, (p, q, w)) = (arrays, [(0, 1, 2), (0, 1, 0), (0, 1, 1), (0, 0, 0), (0, 1, 2), (0, 1, 2)][how as usize]);
        let mut s = 0.0f32;
        for i in 0..3 {
            for j in 0..3 {
                s = [0.0, 0.0, 0.0, 0.0, 1.0, s][how as usize];
                for k in 0..3 {
                    s += v[p][i * 3 + k] * v[q][k * 3 + j];
                }
                v[w][i * 3 + j] = s;
            }
        }
        assert_eq!([m.a, m.b, m.w].map(|a| a.map(f32::to_bits)), v.map(|a| a.map(f32::to_bits)), "{how}");
    }
    for how in 0..4 {
        let arrays: [[f64; 16]; 3] = std::array::from_fn(|n| std::array::from_fn(|i| f(n * 16 + i)));
        let mut m = D { odd: 1, a: arrays[0], b: arrays[1], w: arrays[2] };
        large(&mut m, how);
        let (mut v, w) = (arrays, [2, 0, 2, 1][how as usize]);
        for x in 0..4 {
            for y in 0..4 {
                let (j, i) = if how < 2 { (x, y) } else { (y, x) };
                let mut s = 0.0;
                for k in 0..4 {
                    s += v[0][k * 4 + i] * v[1][j * 4 + k];
                }
                v[w][j * 4 + i] = s;
            }
        }
        assert_eq!([m.a, m.b, m.w].map(|a| a.map(f64::to_bits)), v.map(|a| a.map(f64::to_bits)), "{how}");
    }
}

mod optionals {
    gosling::goose! {
        struct Point { x: i64, y: f32 }
        enum Shape { Dot, Circle { r: f64 }, Box { w: i32, h: i32 } }
        var ps: Point[>..] = [];
        var last: i64 = -1;
        export fn clear() { ps = []; }
        export fn push(p: Point) { ps.push(p); }
        export fn find(x: i64) -> const Point? { for &p in ps { if p.x == x { return p; } } return null; }
        export fn add(a: i64, b: const i64?, c: const i64?) -> i64 { var t = a; if b { t += b; } if c { t += 100 * c; } return t; }
        export fn bump(a: i64?) -> bool { if a { a += 1; return true; } return false; }
        export fn greet(name: const u8[:]?, n: i64) -> u8[>..] { var r: u8[>..] = "hi"; if name { r.append(" "); r.append(name); } return r; }
        export fn zero(xs: f64[:]?) { if xs { for &x in xs { x = 0.0; } } }
        export fn longer(a: const u8[:]?, than: i64) -> const u8[:]? { if a { if a.len > than { return a; } } return null; }
        export fn grown(s: const Shape?) -> Shape { if s { return match s { Dot => Shape.Circle { r: 1.0 }, Circle c => Shape.Circle { r: c.r * 2.0 }, Box b => Shape.Box { w: b.w + 1, h: b.h + 1 } }; } return Shape.Dot; }
        export fn flip(s: Shape?) { if s { s = Shape.Box { w: 7, h: 8 }; } }
        export fn row(m: const i32[3]?) -> i32 { if m { return m[0] + m[1] + m[2]; } return -1; }
        export fn first(xs: const Point[:], big: f32) -> const Point? { for &p in xs { if p.y > big { return p; } } return null; }
        export fn fails(x: const i64?) -> i64 { assert(x); return x; }
    }
    #[test]
    fn optionals_are_options() {
        clear();
        assert_eq!(find(3), None);
        push(Point { x: 3, y: 0.5 });
        push(Point { x: 4, y: 1.5 });
        assert_eq!(find(4), Some(Point { x: 4, y: 1.5 }));
        assert_eq!((add(1, None, None), add(1, Some(2), None), add(1, None, Some(3)), add(1, Some(2), Some(3))), (1, 3, 301, 303));
        let mut n = 41;
        assert!(bump(Some(&mut n)) && !bump(None));
        assert_eq!(n, 42);
        assert_eq!(greet(None, 1), b"hi");
        assert_eq!(greet(Some(b"Ada"), 1), b"hi Ada");
        assert_eq!(greet(Some(b""), 1), b"hi ");
        let mut v = [1.0, 2.0];
        zero(None);
        zero(Some(&mut v));
        assert_eq!(v, [0.0, 0.0]);
        assert_eq!(longer(Some(b"abc"), 2), Some(b"abc".to_vec()));
        assert_eq!(longer(Some(b""), -1), Some(vec![]));
        assert_eq!((longer(Some(b"abc"), 3), longer(None, 0)), (None, None));
        assert_eq!(grown(None), Shape::Dot);
        assert_eq!(grown(Some(Shape::Circle { r: 2.0 })), Shape::Circle { r: 4.0 });
        let mut s = Shape::Dot;
        flip(None);
        flip(Some(&mut s));
        assert_eq!(s, Shape::Box { w: 7, h: 8 });
        assert_eq!((row(None), row(Some([1, 2, 3]))), (-1, 6));
        assert_eq!(first(&[Point { x: 1, y: 1.0 }, Point { x: 2, y: 9.0 }], 5.0).map(|p| p.x), Some(2));
        assert_eq!(first(&[], 5.0), None);
        assert_eq!(fails(Some(5)), 5);
        assert!(std::panic::catch_unwind(|| fails(None)).is_err());
        assert_eq!(fails(Some(6)), 6);
    }
}

mod names {
    gosling::goose! {
        struct Row { a: i64, b: i64, c: i64 }
        var rows: Row[>..] = [];
        // Names that gosling's own code uses too.
        export fn fill(out: i64, n: i64) { for i in n { rows.push(Row { a: out, b: i, c: i }); } }
        export fn rd() -> i64 { var r = rows[0]; r.a }
        export fn wr(d: i64) -> i64[>..] { var r: i64[>..] = []; for x in rows { r.push(x.a + d); } r }
        export fn out(s: const u8[:]) -> u8[>..] { var r: u8[>..] = []; r.append(s); r }
        export fn entry(v: i64) -> i64 { v + 1 }
        export fn globals(p: i64) -> i64 { p + 2 }
        export fn layout(b: i64) -> i64 { b + 3 }
        export fn job(lo: i64) -> i64 { lo + 4 }
    }
}

#[test]
fn exports_may_be_called_anything() {
    names::fill(7, 3);
    assert_eq!((names::rd(), names::wr(1), names::out("goose")), (7, vec![8, 8, 8], b"goose".to_vec()));
    assert_eq!((names::entry(1), names::globals(1), names::layout(1), names::job(1)), (2, 3, 4, 5));
}

mod numbers_in_bytes {
    gosling::goose! {
        // One read each, of eight, four and two bytes, and two where only parts of the number are used.
        export fn eight(s: const u8[:], at: i64) -> u64 { word(s, at) }
        inline fn word(s: const u8[:], at: i64) -> u64 {
            let b = s[at..at + 8];
            b[0] | b[1] as u64 << 8 | b[2] as u64 << 16 | b[3] as u64 << 24 | b[4] as u64 << 32 | b[5] as u64 << 40 | b[6] as u64 << 48 | b[7] as u64 << 56
        }
        export fn four(s: const u8[:], at: i64) -> u32 {
            let b = s[at..at + 8];
            b[3] | b[4] as u32 << 8 | b[5] as u32 << 16 | b[6] as u32 << 24
        }
        export fn two(s: const u8[:], at: i64) -> u16 { let b = s[at..at + 8]; b[1] | b[2] as u16 << 8 }
        export fn parts(s: const u8[:], at: i64) -> u64[2] { let w = word(s, at); [w & 0xffffffff, w << 8] }

        // And these are not such reads: a byte left out, one twice, the other way around, too few, and of two slices.
        export fn gap(s: const u8[:], at: i64) -> u32 { let b = s[at..at + 8]; b[0] | b[1] as u32 << 8 | b[2] as u32 << 16 | b[4] as u32 << 24 }
        export fn twice(s: const u8[:], at: i64) -> u32 { let b = s[at..at + 8]; b[0] | b[1] as u32 << 8 | b[1] as u32 << 16 | b[3] as u32 << 24 }
        export fn big(s: const u8[:], at: i64) -> u32 { let b = s[at..at + 8]; b[3] | b[2] as u32 << 8 | b[1] as u32 << 16 | b[0] as u32 << 24 }
        export fn three(s: const u8[:], at: i64) -> u32 { let b = s[at..at + 8]; b[0] | b[1] as u32 << 8 | b[2] as u32 << 16 }
        export fn mixed(s: const u8[:], t: const u8[:]) -> u32 {
            let a = s[..4];
            let b = t[..4];
            a[0] | b[1] as u32 << 8 | a[2] as u32 << 16 | b[3] as u32 << 24
        }
    }
}

#[test]
fn numbers_are_read_from_bytes() {
    use numbers_in_bytes::*;
    // Large bytes, so that a sign or a carry in the wrong place shows.
    let s: Vec<u8> = (0..64u32).map(|i| (i * 37 + 129) as u8).collect();
    for at in 0..=56 {
        let b: [u8; 8] = s[at..at + 8].try_into().unwrap();
        let w = u64::from_le_bytes(b);
        let u = |i: [usize; 4]| u32::from_le_bytes(i.map(|k| b[k]));
        let i = at as i64;
        assert_eq!((eight(&s, i), four(&s, i), two(&s, i)), (w, u([3, 4, 5, 6]), u16::from_le_bytes([b[1], b[2]])));
        assert_eq!(parts(&s, i), [w & 0xffff_ffff, w << 8]);
        assert_eq!((gap(&s, i), twice(&s, i), big(&s, i)), (u([0, 1, 2, 4]), u([0, 1, 1, 3]), u([3, 2, 1, 0])));
        assert_eq!(three(&s, i), u([0, 1, 2, 3]) & 0xff_ffff);
    }
    let t: Vec<u8> = s.iter().map(|x| !x).collect();
    assert_eq!(mixed(&s, &t), u32::from_le_bytes([s[0], t[1], s[2], t[3]]));
    assert!(std::panic::catch_unwind(|| eight(&s, 57)).is_err());
}

mod bits_by_mask {
    gosling::goose! {
        extern pure fn deposit(x: u64, mask: u64) -> u64 = "gosling_deposit";
        extern pure fn extract(x: u64, mask: u64) -> u64 = "gosling_extract";
        extern pure fn fast_deposit() -> bool = "gosling_fast_deposit";

        // Each is in all versions of a simd fn, and in one that has none.
        simd fn all(xs: const u64[:], masks: const u64[:], out: u64[:]) {
            for x, i in xs {
                let there = deposit(x, masks[i]);
                out[i] = there + extract(there, masks[i]) * 3 + extract(x, masks[i]) * 5;
            }
        }
        export fn versions(xs: const u64[:], masks: const u64[:], out: u64[:]) { all(xs, masks, out); }
        export fn spread(x: u64, mask: u64) -> u64 { deposit(x, mask) }
        export fn gather(x: u64, mask: u64) -> u64 { extract(x, mask) }
        export fn is_fast() -> bool { fast_deposit() }
    }
}

#[test]
fn bits_go_by_mask() {
    use bits_by_mask::*;
    assert_eq!(spread(0b1011, 0xf0), 0xb0);
    assert_eq!(spread(0b1101, 0x8000_0000_0001_0100), 0x8000_0000_0000_0100);
    assert_eq!(gather(0xabcd, 0x0ff0), 0xbc);
    let mut r = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    let xs: Vec<u64> = (0..100).map(|_| next()).collect();
    let mut masks: Vec<u64> = (0..100).map(|_| next() & next()).collect();
    masks[..3].copy_from_slice(&[0, 1 << 63, !0]);
    let mut out = [0; 100];
    versions(&xs, &masks, &mut out);
    for ((x, m), o) in xs.iter().zip(&masks).zip(out) {
        let low = if m.count_ones() == 64 { !0 } else { (1 << m.count_ones()) - 1 };
        assert_eq!((spread(*x, *m) & !m, gather(spread(*x, *m), *m)), (0, x & low));
        assert_eq!(spread(gather(*x, *m), *m), x & m);
        assert_eq!(o, spread(*x, *m).wrapping_add((x & low).wrapping_mul(3)).wrapping_add(gather(*x, *m).wrapping_mul(5)));
    }
    if cfg!(not(target_arch = "x86_64")) {
        assert!(!is_fast());
    }
}
