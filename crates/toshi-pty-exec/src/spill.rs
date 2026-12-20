//! Private, immediately unlinked file storage for bounded UTF-8 output.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_NAME: AtomicU64 = AtomicU64::new(1);
/// How many taken names [`create`] steps over before it gives up.
const NAME_TRIES: usize = 64;

/// A UTF-8 byte ring in a private file. Clones share the backing file, not
/// the cursor: use one writer and do not treat a clone as a frozen snapshot.
#[derive(Clone)]
pub struct Spill {
    file: Arc<File>,
    capacity: u64,
    /// Text bytes ever written; the file keeps the last `capacity` of them.
    written: u64,
    /// The bytes of a character the output pushed so far ends in the middle of, held until the rest arrives.
    carry: Vec<u8>,
}

impl Spill {
    /// Creates a ring in the system temporary directory (minimum one byte).
    pub fn create(capacity: usize) -> io::Result<Self> {
        Self::create_with_prefix("toshi-pty-exec-spill", capacity)
    }

    /// Like [`Self::create`], with a caller-provided filename prefix.
    /// Directory components are rejected.
    pub fn create_with_prefix(prefix: &str, capacity: usize) -> io::Result<Self> {
        if prefix.is_empty() || prefix.contains('/') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            file: Arc::new(create(prefix)?),
            capacity: u64::try_from(capacity).unwrap_or(u64::MAX).max(1),
            written: 0,
            carry: Vec::new(),
        })
    }

    /// Adds `bytes` as UTF-8 text, each invalid sequence replaced, whatever way the calls split a character.
    pub fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut joined = self.carry.clone();
        joined.extend_from_slice(bytes);
        let whole = joined.len() - unfinished(&joined);
        self.write(String::from_utf8_lossy(&joined[..whole]).as_bytes())?;
        self.carry = joined.split_off(whole);
        Ok(())
    }

    /// The length of all the text written, whether the file still keeps it or not.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// An incomplete UTF-8 sequence not yet included in [`Self::written`].
    pub fn carry(&self) -> &[u8] {
        &self.carry
    }

    /// The last `len` bytes of text, or all the file keeps when that is less. The first may be inside a character.
    pub fn last(&self, len: usize) -> io::Result<Vec<u8>> {
        let kept = self.written.min(self.capacity);
        let len = len.min(usize::try_from(kept).unwrap_or(usize::MAX));
        let mut out = vec![0; len];
        let mut from = self.written - len as u64;
        let mut rest = out.as_mut_slice();
        while !rest.is_empty() {
            let (at, run) = self.run(from, rest.len());
            let (head, tail) = rest.split_at_mut(run);
            self.file.read_exact_at(head, at)?;
            from += run as u64;
            rest = tail;
        }
        Ok(out)
    }

    /// Metadata for the open file, which has no directory entry.
    pub fn metadata(&self) -> io::Result<fs::Metadata> {
        self.file.metadata()
    }

    #[cfg(test)]
    pub(crate) fn make_read_only(&mut self) -> io::Result<()> {
        self.file = Arc::new(File::open("/dev/null")?);
        Ok(())
    }

    fn write(&mut self, text: &[u8]) -> io::Result<()> {
        let skipped = text
            .len()
            .saturating_sub(usize::try_from(self.capacity).unwrap_or(usize::MAX));
        let mut from = self.written + skipped as u64;
        let mut rest = &text[skipped..];
        while !rest.is_empty() {
            let (at, run) = self.run(from, rest.len());
            self.file.write_all_at(&rest[..run], at)?;
            from += run as u64;
            rest = &rest[run..];
        }
        self.written += text.len() as u64;
        Ok(())
    }

    /// Where in the file the text's byte `from` lies, and how many of `len` bytes follow it before the ring wraps.
    fn run(&self, from: u64, len: usize) -> (u64, usize) {
        let at = from % self.capacity;
        let left = usize::try_from(self.capacity - at).unwrap_or(usize::MAX);
        (at, len.min(left))
    }
}

/// A private temporary file: created `0600` under a name nothing holds, never through a link, and
/// unlinked before anything is written to it.
fn create(prefix: &str) -> io::Result<File> {
    let folder = std::env::temp_dir();
    for _ in 0..NAME_TRIES {
        let seq = NEXT_NAME.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("{prefix}-{}-{seq}", std::process::id()));
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path);
        match opened {
            Ok(file) => {
                fs::remove_file(&path)?;
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// How many bytes at the end of `bytes` begin a UTF-8 character that more bytes could still finish.
pub(crate) fn unfinished(bytes: &[u8]) -> usize {
    (1..=bytes.len().min(3))
        .find(|&len| {
            std::str::from_utf8(&bytes[bytes.len() - len..])
                .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
        })
        .unwrap_or(0)
}
