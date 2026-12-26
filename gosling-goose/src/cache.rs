use std::path::PathBuf;

/// Where gosling keeps what takes long to make: `GOSLING_HOME`, or a directory of its own among the
/// user's caches.
pub fn dir() -> Option<PathBuf> {
    let var = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("GOSLING_HOME").or_else(|| {
        let caches = if cfg!(windows) {
            var("LOCALAPPDATA")
        } else if cfg!(target_os = "macos") {
            var("HOME").map(|p| p.join("Library/Caches"))
        } else {
            var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|p| p.join(".cache")))
        };
        caches.map(|p| p.join("gosling"))
    })
}
