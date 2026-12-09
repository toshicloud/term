#[cfg(any(feature = "graphics", not(target_arch = "wasm32")))]
use std::io::Read;

/// Inflate a zlib payload, reading at most `cap + 1` bytes so a
/// decompression bomb is rejected without unbounded allocation.
#[cfg(feature = "graphics")]
pub(super) fn inflate(raw: &[u8], cap: usize) -> Result<Vec<u8>, &'static str> {
    use flate2::read::ZlibDecoder;

    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let mut out = Vec::new();
    ZlibDecoder::new(raw)
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|_| "EINVAL:invalid zlib data")?;
    if out.len() > cap {
        return Err("ENOSPC:decompressed payload limit");
    }
    Ok(out)
}

/// Zlib support is compiled out without the `graphics` feature.
#[cfg(not(feature = "graphics"))]
pub(super) fn inflate(_raw: &[u8], _cap: usize) -> Result<Vec<u8>, &'static str> {
    Err(super::ENOTSUP_OPTION)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn read_file_payload(
    _path: &[u8],
    _temp: bool,
    _offset: u64,
    _size: u64,
    _cap: usize,
) -> Result<Vec<u8>, &'static str> {
    Err(super::ENOTSUP_OPTION)
}

/// `t=f` / `t=t`: read a regular file named by the payload, bounded by
/// `cap`. Temp files are unlinked only inside a temp directory and when the
/// name carries Kitty's `tty-graphics-protocol` marker.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_file_payload(
    path: &[u8],
    temp: bool,
    offset: u64,
    size: u64,
    cap: usize,
) -> Result<Vec<u8>, &'static str> {
    let path = std::str::from_utf8(path).map_err(|_| "EINVAL:invalid file path")?;
    if path.is_empty() || path.contains('\0') {
        return Err("EINVAL:invalid file path");
    }
    let path = std::path::Path::new(path);
    if !path.is_absolute() {
        return Err("EINVAL:invalid file path");
    }
    let bytes = read_regular_file(path, offset, size, cap)?;
    if temp && let Some(file) = removable_temp_file(path) {
        let _ = std::fs::remove_file(file);
    }
    Ok(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_regular_file(
    path: &std::path::Path,
    offset: u64,
    size: u64,
    cap: usize,
) -> Result<Vec<u8>, &'static str> {
    use std::io::{Seek, SeekFrom};
    // `metadata` follows symlinks: a link to a FIFO, device or directory is
    // rejected before `open` could block on it.
    let metadata = std::fs::metadata(path).map_err(|_| "EBADF:file not found")?;
    if !metadata.is_file() {
        return Err("EBADF:not a regular file");
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Never block if the path is swapped for a FIFO after the check.
        options.custom_flags(O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(|_| "EBADF:cannot open file")?;
    let metadata = file.metadata().map_err(|_| "EBADF:cannot stat file")?;
    if !metadata.is_file() {
        return Err("EBADF:not a regular file");
    }
    let len = metadata.len();
    if offset > len {
        return Err("EINVAL:file offset out of range");
    }
    let available = len - offset;
    let want = if size == 0 {
        available
    } else {
        size.min(available)
    };
    if want > u64::try_from(cap).unwrap_or(u64::MAX) {
        return Err("ENOSPC:file exceeds byte budget");
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| "EBADF:cannot seek file")?;
    let mut out = Vec::new();
    // `take` caps the read even if the file grows after the size check.
    file.take(want)
        .read_to_end(&mut out)
        .map_err(|_| "EBADF:cannot read file")?;
    Ok(out)
}

#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android")),
    not(target_arch = "wasm32")
))]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    not(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "sparc",
        target_arch = "sparc64"
    ))
))]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "mips", target_arch = "mips64")
))]
const O_NONBLOCK: i32 = 0o200;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "sparc", target_arch = "sparc64")
))]
const O_NONBLOCK: i32 = 0x4000;

/// Canonical path of a `t=t` file that may be unlinked: a regular file (not
/// a symlink) carrying Kitty's `tty-graphics-protocol` marker whose canonical
/// parent *is* a canonical temp root, so no intermediate directory exists
/// that could be swapped between the check and the unlink.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn removable_temp_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if !std::fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let file = path.canonicalize().ok()?;
    if !file
        .file_name()?
        .to_str()?
        .contains("tty-graphics-protocol")
    {
        return None;
    }
    let parent = file.parent()?;
    sticky_temp_roots()
        .iter()
        .any(|root| parent == root)
        .then_some(file)
}

/// Canonical system temp roots a `t=t` file may be unlinked from: `/tmp`
/// and `/var/tmp`, and only while they are sticky directories.
/// `TMPDIR` is deliberately not trusted: an arbitrary user-writable
/// directory could be renamed or swapped between the check and the unlink.
/// (`std::env::temp_dir()` is covered whenever it canonicalizes to one of
/// these roots.)
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub(super) fn sticky_temp_roots() -> Vec<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    ["/tmp", "/var/tmp"]
        .iter()
        .filter_map(|root| std::path::Path::new(root).canonicalize().ok())
        .filter(|root| {
            std::fs::metadata(root).is_ok_and(|meta| meta.is_dir() && meta.mode() & 0o1000 != 0)
        })
        .collect()
}

/// Without a Unix sticky temp root no `t=t` file is ever unlinked.
#[cfg(all(not(unix), not(target_arch = "wasm32")))]
pub(super) fn sticky_temp_roots() -> Vec<std::path::PathBuf> {
    Vec::new()
}
