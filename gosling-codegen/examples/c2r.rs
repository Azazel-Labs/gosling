//! c2r <file.c> ...: translates what `gosling` hands to its C translator, for looking at.
fn main() {
    let (mut ok, mut bad) = (0, 0);
    let quiet = std::env::args().len() > 2;
    for f in std::env::args().skip(1) {
        let c = std::fs::read_to_string(&f).unwrap();
        match gosling_codegen::c::translate(&c, true, &[("GS_VEC", "0"), ("GS_SPMD_INTRIN", "1")], "/tmp/key".as_ref()) {
            Ok(r) => {
                ok += 1;
                if quiet { std::fs::write(format!("{}.new.rs", f.trim_end_matches(".c")), r).unwrap() } else { print!("{r}") }
            }
            Err(e) => {
                bad += 1;
                println!("{f}: {e}");
            }
        }
    }
    eprintln!("{ok} translated, {bad} not");
}
