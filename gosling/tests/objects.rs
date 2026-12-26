use gosling::{goose, View};
use std::panic::{catch_unwind, AssertUnwindSafe};

goose! {
    /// An order book.
    pub(crate) struct Book;

    import std;

    struct Order { price: i32, qty: i64 }
    enum Side { Buy, Sell { qty: i64 } }

    const PRIMES: i64[4] = [2, 3, 5, 7];
    var orders: Order[>..] = [];
    var names: u8[>..<] = [];
    var last: i64[3] = [1, 2, 3];

    export fn add(price: i32, qty: i64) -> i64 { orders.push(Order { price, qty }); last[0] = qty; orders.len }
    export fn all() -> const Order[:] { orders }
    export fn first(n: i64) -> const Order[:] { orders[0..n] }
    export fn above(price: i32) -> Order[>..] { var r: Order[>..] = []; for o in orders { if o.price > price { r.push(o); } } r }
    export fn sides() -> Side[>..] { var r: Side[>..] = []; for o in orders { if o.price > 0 { r.push(Side.Sell { qty: o.qty }); } else { r.push(Side.Buy); } } r }
    export fn latest() -> const i64[:] { last }
    export fn primes() -> const i64[:] { PRIMES }
    export fn same(xs: const i64[:]) -> const i64[:] { xs }
    export fn maybe(s: const u8[:]?, yes: bool) -> const u8[:]? { if yes { return s; } return null; }
    export fn best() -> const Order? { if orders.len == 0 { return null; } return orders[0]; }
    export fn name(s: const u8[:]) -> const u8[:] { names.append(s); names }
    export fn echo(s: const u8[:]) -> const u8[:] { s }
    export fn fail() { orders.push(Order { price: 0, qty: 0 }); abort("on purpose"); }
}

mod other {
    gosling::goose_file!(pub struct Counter = "tests/counter.goose");
}

fn book(n: i32) -> Book {
    let mut b = Book::new();
    for i in 0..n {
        b.add(i, i as i64 * 10);
    }
    b
}

#[test]
fn objects_are_separate() {
    let (mut a, mut b) = (Book::new(), Book::default());
    assert_eq!((a.add(1, 10), a.add(2, 20), b.add(3, 30)), (1, 2, 1));
    assert_eq!((a.all().len(), b.all().len()), (2, 1));
    let mut c = other::Counter::new();
    c.count();
    assert_eq!((c.count(), other::Counter::new().count()), (2, 1));
    assert_eq!(format!("{a:?}"), "Book { .. }");
}

#[test]
fn results_stay_where_they_are() {
    let mut b = book(1000);
    let v: View<Order> = b.all();
    let p = v.get(500).unwrap();
    assert_eq!(({ p.price }, { p.qty }), (500, 5000));
    assert_eq!(v.iter().map(|o| o.qty).sum::<i64>(), 4_995_000);
    // Goose's own memory, both times.
    let at = b.name("goose").as_ptr();
    assert_eq!(b.name(""), "goose".as_bytes());
    assert_eq!(b.name("").as_ptr(), at);
    assert_eq!(b.first(3).to_vec().len(), 3);
    assert_eq!(b.above(997).iter().map(|o| o.price).collect::<Vec<_>>(), [998, 999]);
    assert_eq!(b.sides().iter().skip(1).next(), Some(Side::Sell { qty: 10 }));
    assert_eq!(b.latest(), [9990, 2, 3]);
    assert_eq!(b.maybe(Some(b"honk"), true).unwrap(), b"honk");
    assert!(b.maybe(Some(b"honk"), false).is_none() && b.maybe(None, true).is_none());
    assert_eq!(b.best().map(|o| o.price), Some(0));
    assert!(Book::new().best().is_none() && Book::new().all().is_empty());
}

#[test]
fn what_is_not_the_objects_is_copied() {
    let mut b = Book::new();
    assert_eq!(b.primes(), [2, 3, 5, 7]);
    // The arguments are gone when the results are looked at.
    let v = b.same(&vec![4i64; 100]);
    let _other = vec![5i64; 100];
    assert_eq!(v, vec![4i64; 100]);
    let v = b.echo(String::from("a goose honks, and honks, and honks"));
    let _other = String::from("nor does a duck, nor does a duck!!!");
    assert_eq!(v, b"a goose honks, and honks, and honks");
}

#[test]
fn one_can_go_to_another_thread() {
    let mut b = book(10);
    let b = std::thread::spawn(move || {
        b.add(1, 1);
        b
    });
    let mut b = b.join().unwrap();
    assert_eq!(b.all().len(), 11);
    // Several threads read one result.
    let v = b.all();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| assert_eq!(v.iter().map(|o| o.price as i64).sum::<i64>(), 46));
        }
    });
    let shared = std::sync::Mutex::new(book(0));
    std::thread::scope(|s| {
        for t in 0..8 {
            let shared = &shared;
            s.spawn(move || (0..100).for_each(|i| _ = shared.lock().unwrap().add(t, i)));
        }
    });
    assert_eq!(shared.into_inner().unwrap().all().len(), 800);
}

#[test]
fn a_failure_is_a_panic_and_a_fresh_start() {
    let (mut a, mut b) = (book(5), book(6));
    assert!(catch_unwind(AssertUnwindSafe(|| a.fail())).is_err());
    assert_eq!((a.all().len(), b.all().len()), (0, 6));
    assert_eq!(a.add(1, 1), 1);
}

#[test]
fn many_give_their_memory_back() {
    for _ in 0..20_000 {
        assert_eq!(Book::new().add(1, 2), 1);
    }
    let many: Vec<Book> = (0..300).map(book).collect();
    for (i, mut b) in many.into_iter().enumerate() {
        assert_eq!(b.all().len(), i);
    }
}
