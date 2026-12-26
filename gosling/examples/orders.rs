//! cargo run --release --example orders
gosling::goose! {
    // Each order is one run of bytes: no pointers, no allocations.
    struct Item  { sku: u8[varint], qty: varint, cents: varint }
    struct Order { id: varint, customer: u8[varint], items: Item[varint] }

    var book: Order[>..] = [];

    export fn add(id: i64, customer: const u8[:], cents: i64) {
        book.push(Order { id: id, customer: customer,
                          items: [Item { sku: "SKU-441", qty: 2, cents: cents },
                                  Item { sku: "SKU-7", qty: 1, cents: 500 }] });
    }

    export fn revenue() -> i64 {
        var t = 0;
        for o in book { for i in o.items { t += i.qty * i.cents; } }
        t
    }
}

fn main() {
    for id in 0..1_000_000 {
        add(id, "alice", 1999);
    }
    println!("{} cents", revenue());
}
