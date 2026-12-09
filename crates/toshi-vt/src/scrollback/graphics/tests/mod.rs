use super::*;

/// Test-only stand-in for the old `base64::STANDARD` engine so sibling test
/// modules keep calling `STANDARD.encode(..)` / `STANDARD.decode(..)`.
struct Standard;

const STANDARD: Standard = Standard;

impl Standard {
    fn encode<T: AsRef<[u8]>>(&self, input: T) -> String {
        crate::base64_rfc4648::encode(input.as_ref())
    }

    fn decode<T: AsRef<[u8]>>(
        &self,
        input: T,
    ) -> Result<Vec<u8>, crate::base64_rfc4648::DecodeError> {
        crate::base64_rfc4648::decode(input.as_ref())
    }
}

/// 4×2 RGB: R G B Y / C M W K (24 bytes).
const RGB_4X2_B64: &str = "/wAAAP8AAAD///8AAP///wD/////AAAA";

fn transmit_rgb(
    graphics: &mut GraphicsStore,
    action: char,
    keys: &str,
    col: u16,
    row: i32,
    alt: bool,
) -> (Vec<Vec<u8>>, Option<InlineImage>) {
    let payload = format!("Ga={action},f=24,s=4,v=2,{keys};{RGB_4X2_B64}");
    graphics.handle_apc(payload.as_bytes(), col, row, alt)
}

fn transmit_rgb_t(
    graphics: &mut GraphicsStore,
    keys: &str,
    col: u16,
    row: i32,
    alt: bool,
) -> (Vec<Vec<u8>>, Option<InlineImage>) {
    transmit_rgb(graphics, 'T', keys, col, row, alt)
}

fn ok_reply(id: u32, placement: u32) -> Vec<u8> {
    let p = if placement != 0 {
        format!(",p={placement}")
    } else {
        String::new()
    };
    format!("\x1b_Gi={id}{p};OK\x1b\\").into_bytes()
}

fn enotsup_reply(id: u32, placement: u32) -> Vec<u8> {
    let p = if placement != 0 {
        format!(",p={placement}")
    } else {
        String::new()
    };
    format!("\x1b_Gi={id}{p};ENOTSUP:unsupported transmission or placement option\x1b\\")
        .into_bytes()
}

fn reply_text(reply: &[Vec<u8>]) -> String {
    reply
        .iter()
        .map(|r| String::from_utf8_lossy(r).into_owned())
        .collect()
}

#[cfg(feature = "graphics")]
fn zlib(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    assert!(encoder.write_all(bytes).is_ok());
    encoder.finish().unwrap_or_default()
}

fn rgb_4x2() -> Vec<u8> {
    STANDARD.decode(RGB_4X2_B64).unwrap_or_default()
}

fn positions(graphics: &GraphicsStore) -> Vec<(u32, u32, u16, i32)> {
    let mut out: Vec<_> = graphics
        .snapshot(0, 60, false, (8, 16))
        .iter()
        .map(|i| (i.id, i.placement_id, i.col, i.row))
        .collect();
    out.sort_unstable();
    out
}

/// 2×1 RGBA root: red, green.
fn animated_root(graphics: &mut GraphicsStore, id: u32) {
    let root = STANDARD.encode([255, 0, 0, 255, 0, 255, 0, 255]);
    let payload = format!("Ga=t,f=32,s=2,v=1,i={id};{root}");
    assert_eq!(
        graphics.handle_apc(payload.as_bytes(), 0, 0, false).0,
        [ok_reply(id, 0)]
    );
    let place = format!("Ga=p,i={id},p=1");
    graphics.handle_apc(place.as_bytes(), 0, 0, false);
}

fn shown(graphics: &GraphicsStore) -> Vec<u8> {
    graphics.snapshot(0, 5, false, (8, 16))[0]
        .data
        .bytes
        .to_vec()
}

/// A fresh file in the system temp root (`/tmp` on Unix, never
/// `TMPDIR`), unique per process and call, created with `create_new`
/// so it never follows or clobbers an existing path.
#[cfg(not(target_arch = "wasm32"))]
fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
    temp_file_in(&test_temp_root(), name, bytes)
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn test_temp_root() -> std::path::PathBuf {
    std::path::PathBuf::from("/tmp")
}

#[cfg(all(not(unix), not(target_arch = "wasm32")))]
fn test_temp_root() -> std::path::PathBuf {
    std::env::temp_dir()
}

#[cfg(not(target_arch = "wasm32"))]
fn temp_file_in(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("toshi-vt-{}-{n}-{name}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path);
    let Ok(mut file) = file else {
        panic!("cannot create {}", path.display());
    };
    assert!(file.write_all(bytes).is_ok());
    path
}

#[cfg(not(target_arch = "wasm32"))]
fn file_apc(graphics: &mut GraphicsStore, medium: char, id: u32, path: &str) -> String {
    let payload = format!(
        "Ga=T,t={medium},f=24,s=4,v=2,i={id};{}",
        STANDARD.encode(path)
    );
    reply_text(&graphics.handle_apc(payload.as_bytes(), 0, 0, false).0)
}

mod animation;
mod erase;
mod files;
mod placement;
mod transmit;
