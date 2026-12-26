//! gosling [--main] [--object=Name] file.goose: prints the Rust the macros would generate, to read or to keep.
use gosling_codegen::{expand, Input};
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("usage: gosling [--main] [--object=Name] file.goose");
        std::process::exit(2);
    };
    let source = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(1);
    });
    let input = Input {
        source,
        display: path.clone(),
        path: Some(path.into()),
        rt: "::gosling::__rt".into(),
        main: args.iter().any(|a| a == "--main"),
        object: args.iter().find_map(|a| a.strip_prefix("--object=")).map(Into::into),
        defines: vec![],
    };
    match expand(&input) {
        Ok(o) => print!("{}", o.rust),
        Err(e) => {
            eprintln!("{path}: {e}");
            std::process::exit(1);
        }
    }
}
