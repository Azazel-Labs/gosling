//! cargo run --example events: Goose enums and arrays as Rust enums and Vecs.
gosling::goose! {
    enum Level { Info, Warn, Error }
    enum Event { Tick, Log { level: Level, code: i32 } }
    export fn parse(text: const u8[:]) -> Event[>..] {
        var out: Event[>..] = [];
        for c in text {
            if c == '.' { out.push(Event.Tick); }
            if c == '!' { out.push(Event.Log { level: Level.Error, code: out.len as! i32 }); }
        }
        out
    }
}
fn main() {
    for e in parse(".!.") { println!("{e:?}"); }
}
