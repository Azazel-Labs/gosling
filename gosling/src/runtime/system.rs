//! Files, the terminal, the clock: what Goose's std asks the system for. All of it is Rust's std.
//! A path is UTF-8. One that is too long, or has a zero byte, names nothing.

use super::regions::{provide, room};
use super::{Builder, bytes};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn path(b: &[u8]) -> Option<&Path> {
    if b.len() >= 4096 || b.contains(&0) {
        return None;
    }
    #[cfg(unix)]
    return Some(Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b)));
    #[cfg(not(unix))]
    core::str::from_utf8(b).ok().map(Path::new)
}
macro_rules! path { ($p:ident, $n:ident) => {
    match path(unsafe { bytes($p, $n) }) { Some(p) if !p.as_os_str().is_empty() => p, _ => return 0 }
} }

/// Appends up to `max` bytes to `out`, or on an error none.
fn read(mut f: impl Read, max: i64, out: Builder) -> io::Result<i64> {
    let (mut got, mut block) = (0i64, [0u8; 65536]);
    while got < max {
        let want = (max - got).min(1 << 20) as usize;
        let top = out.top();
        // Past the first block it goes right where it belongs. The system does not write to memory
        // that is not there yet, and what does not fit has to end in the stack's guard.
        let direct = got >= 65536 && room(top as usize) >= want;
        let b = if direct {
            provide(top, want);
            unsafe { core::slice::from_raw_parts_mut(top, want) }
        } else {
            &mut block[..want.min(65536)]
        };
        match f.read(b) {
            Ok(0) => break,
            Ok(n) => {
                if direct { out.grow(n as isize) } else { out.push(&b[..n]) }
                got += n as i64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                out.grow(-(got as isize));
                return Err(e);
            }
        }
    }
    Ok(got)
}

pub unsafe fn gs_os_read_file(p: *const u8, n: i64, out: Builder) -> u8 {
    let p = path!(p, n);
    File::open(p).and_then(|f| read(f, i64::MAX, out)).is_ok() as u8
}
pub unsafe fn gs_os_read_file_range(p: *const u8, n: i64, offset: i64, max: i64, out: Builder) -> i64 {
    let Some(p) = path(unsafe { bytes(p, n) }).filter(|_| offset >= 0 && max >= 0) else { return -1 };
    let read = || {
        let mut f = File::open(p)?;
        f.seek(SeekFrom::Start(offset as u64))?;
        read(f, max, out)
    };
    read().unwrap_or(-1)
}
pub unsafe fn gs_os_write_file(p: *const u8, n: i64, data: *const u8, len: i64) -> u8 {
    fs::write(path!(p, n), unsafe { bytes(data, len) }).is_ok() as u8
}
pub unsafe fn gs_os_append_file(p: *const u8, n: i64, data: *const u8, len: i64) -> u8 {
    let f = OpenOptions::new().append(true).create(true).open(path!(p, n));
    f.and_then(|mut f| f.write_all(unsafe { bytes(data, len) })).is_ok() as u8
}
pub unsafe fn gs_os_file_exists(p: *const u8, n: i64) -> u8 {
    fs::metadata(path!(p, n)).is_ok_and(|m| !m.is_dir()) as u8
}
pub unsafe fn gs_os_is_dir(p: *const u8, n: i64) -> u8 {
    path!(p, n).is_dir() as u8
}
pub unsafe fn gs_os_remove_file(p: *const u8, n: i64) -> u8 {
    fs::remove_file(path!(p, n)).is_ok() as u8
}
pub unsafe fn gs_os_remove_dir(p: *const u8, n: i64) -> u8 {
    fs::remove_dir(path!(p, n)).is_ok() as u8
}
/// Whether there is one afterwards.
pub unsafe fn gs_os_make_dir(p: *const u8, n: i64) -> u8 {
    let p = path!(p, n);
    (fs::create_dir(p).is_ok() || p.is_dir()) as u8
}

/// In one step: `to` is the old file or the new one at any time.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    if cfg!(windows) {
        // Someone, such as a virus scanner, may have either open for a moment.
        let mut wait = 0;
        loop {
            let e = match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            let never = fs::metadata(to).is_ok_and(|m| m.is_dir() || m.permissions().readonly());
            if !matches!(e.raw_os_error(), Some(5 | 32)) || never || wait > 512 {
                return Err(e);
            }
            std::thread::sleep(std::time::Duration::from_millis(wait));
            wait = (wait * 2).max(1);
        }
    }
    fs::rename(from, to)?;
    // It is on the disk once the directory is. It has happened either way.
    let dir = to.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let _ = File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}
pub unsafe fn gs_os_rename_file(p: *const u8, n: i64, to: *const u8, m: i64) -> u8 {
    replace(path!(p, n), path!(to, m)).is_ok() as u8
}
/// Written beside it and then moved there, so that it is the old file or all of the new.
pub unsafe fn gs_os_write_file_atomic(p: *const u8, n: i64, data: *const u8, len: i64) -> u8 {
    let p = path!(p, n);
    let write = |new: &Path, mut f: File| {
        if cfg!(unix) {
            if let Ok(m) = fs::metadata(p) {
                f.set_permissions(m.permissions())?;
            }
        }
        f.write_all(unsafe { bytes(data, len) })?;
        f.sync_all()?;
        drop(f);
        replace(new, p)
    };
    for _ in 0..8 {
        let mut new = p.as_os_str().to_owned();
        new.push(format!(".{:016x}.tmp", unsafe { gs_os_random_u64() }));
        let new = PathBuf::from(new);
        match OpenOptions::new().write(true).create_new(true).open(&new) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return 0,
            Ok(f) => {
                let done = write(&new, f).is_ok();
                if !done {
                    let _ = fs::remove_file(&new);
                }
                return done as u8;
            }
        }
    }
    0
}
/// The names in it, in order, each on a line. One with a newline in it, or that is not Unicode on
/// Windows, cannot be, and is left out.
pub unsafe fn gs_os_list_dir(p: *const u8, n: i64, out: Builder) -> u8 {
    let list = || -> io::Result<Vec<Vec<u8>>> {
        fs::read_dir(match path(unsafe { bytes(p, n) }) {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => return Err(io::ErrorKind::NotFound.into()),
        })?
        .filter_map(|e| e.map(|e| text(&e.file_name()).filter(|n| !n.contains(&b'\n'))).transpose())
        .collect()
    };
    let Ok(mut names) = list() else { return 0 };
    names.sort_unstable();
    for n in names {
        out.push(&n);
        out.push(b"\n");
    }
    1
}
fn text(s: &std::ffi::OsStr) -> Option<Vec<u8>> {
    #[cfg(unix)]
    return Some(std::os::unix::ffi::OsStrExt::as_bytes(s).to_vec());
    #[cfg(not(unix))]
    s.to_str().map(|s| s.as_bytes().to_vec())
}

/// Every print is out when it returns: nothing is lost to a panic, and all is in order with stderr.
pub unsafe fn gs_out_bytes(p: *const u8, len: i64) {
    let mut o = io::stdout().lock();
    let _ = o.write_all(unsafe { bytes(p, len) }).and_then(|()| o.flush());
}
pub unsafe fn gs_os_write_stdout(p: *const u8, len: i64) {
    unsafe { gs_out_bytes(p, len) }
}
pub unsafe fn gs_os_write_stderr(p: *const u8, len: i64) {
    let _ = io::stderr().write_all(unsafe { bytes(p, len) });
}
pub unsafe fn gs_os_flush_stdout() {
    let _ = io::stdout().flush();
}
/// A line without its end, or 0 if there is none left.
pub unsafe fn gs_os_read_line(out: Builder) -> u8 {
    let mut line = Vec::new();
    match io::stdin().lock().read_until(b'\n', &mut line) {
        Ok(1..) => {}
        _ => return 0,
    }
    let line = line.strip_suffix(b"\n").map_or(&line[..], |l| l.strip_suffix(b"\r").unwrap_or(l));
    out.push(line);
    1
}
pub unsafe fn gs_os_read_stdin(out: Builder) {
    let _ = read(io::stdin().lock(), i64::MAX, out);
}
pub unsafe fn gs_os_read_stdin_max(out: Builder, max: i64) -> u8 {
    read(io::stdin().lock(), max, out).is_ok_and(|n| n > 0) as u8
}

// The arguments are the Rust program's, which has not said that Goose may have them.
pub unsafe fn gs_os_arg_count() -> i64 {
    1
}
pub unsafe fn gs_os_arg(i: i64, out: Builder) {
    if i == 0 {
        out.push(b"gosling");
    }
}
pub unsafe fn gs_os_getenv(p: *const u8, n: i64, out: Builder) -> u8 {
    let name = path!(p, n);
    if unsafe { bytes(p, n) }.contains(&b'=') {
        return 0; // std would panic.
    }
    match std::env::var_os(name).as_deref().and_then(text) {
        Some(v) => out.push(&v),
        None => return 0,
    }
    1
}
/// The directory of the running program, or on a Mac of its bundle's resources, with a separator.
pub unsafe fn gs_os_resource_dir(out: Builder) -> u8 {
    let Some(mut exe) = std::env::current_exe().and_then(|p| if cfg!(windows) { Ok(p) } else { p.canonicalize() }).ok() else { return 0 };
    exe.pop();
    if cfg!(target_vendor = "apple") && exe.ends_with("Contents/MacOS") {
        exe.set_file_name("Resources");
    }
    exe.push("");
    match text(exe.as_os_str()) {
        Some(p) => out.push(&p),
        None => return 0,
    }
    1
}

pub unsafe fn gs_os_time_ns() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}
/// Since some moment before.
pub unsafe fn gs_os_clock_ns() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    1_000_000_000 + start.elapsed().as_nanos() as i64
}
pub unsafe fn gs_os_sleep_ms(ms: i64) {
    std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
}

fn entropy(b: &mut [u8]) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(algorithm: *mut core::ffi::c_void, b: *mut u8, n: u32, flags: u32) -> i32;
        }
        // 2: the system's own generator.
        return b.chunks_mut(1 << 30).all(|b| unsafe { BCryptGenRandom(core::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, 2) } >= 0);
    }
    #[cfg(not(windows))]
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).is_ok()
}
pub unsafe fn gs_os_random_bytes(p: *mut u8, n: i64) -> u8 {
    (n <= 0 || entropy(unsafe { core::slice::from_raw_parts_mut(p, n as usize) })) as u8
}
pub unsafe fn gs_os_random_u64() -> u64 {
    let mut b = [0; 8];
    if entropy(&mut b) {
        return u64::from_ne_bytes(b);
    }
    // Which Rust seeds its hash maps with.
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}
