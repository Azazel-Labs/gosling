//! Goose inside Rust. See the README.
//!
//! ```
//! gosling::goose! {
//!     export fn longest(text: const u8[:]) -> i64 {
//!         var best = 0;
//!         var run = 0;
//!         for c in text {
//!             if c == ' ' { run = 0; } else { run++; }
//!             if run > best { best = run; }
//!         }
//!         best
//!     }
//! }
//! assert_eq!(longest("a goose honks"), 5);
//! ```
pub use gosling_macros::{goose, goose_file};

mod view;
pub use view::View;

#[doc(hidden)]
#[path = "rt.rs"]
pub mod __rt;
