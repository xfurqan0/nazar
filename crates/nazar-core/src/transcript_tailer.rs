//! The incremental JSONL tailer. The port of `packages/core/src/transcript-tailer.ts`.
//!
//! Transcripts are append-only and reach tens of megabytes, so the one thing this must
//! never do is read a file twice. It keeps a byte offset per file and reads only what was
//! appended since the last call. The edges, all tested in `tests/transcript_tailer.rs`:
//!
//! - **Partial trailing line.** A read can land mid-line. The remainder is kept as
//!   **bytes** — a UTF-8 sequence can be split across the boundary too — and completed by
//!   the next read.
//! - **Truncation and rotation.** A file shorter than the offset is not the file the offset
//!   was into; nor is a different file of the same length (a rename-and-replace). Either
//!   restarts at zero and reports `restarted`, so the caller throws its derived state away.
//! - **CRLF.** A `\r` before the `\n` is stripped.
//! - **BOM.** Stripped once, at offset zero only, and only when no partial line is pending.
//! - **Empty lines** are never emitted.
//! - **Capped reads.** [`TailerOptions::max_bytes_per_read`] bounds one call; the caller
//!   loops until `bytes_read` is zero.
//!
//! ## File identity
//!
//! "Is this still the file I had an offset into" is answered from the file's identity,
//! which must not move when the file is appended to:
//!
//! - **Unix:** device and inode from `stat`, plus the birth time where the filesystem has
//!   one (`statx` on Linux). An inode of zero falls back to the head signature.
//! - **Windows:** the volume serial number and the 64-bit file index from
//!   `GetFileInformationByHandle`, plus the creation time — the same facts Node's `stat`
//!   reports as `dev`, `ino` and `birthtimeMs` there. The handle is opened for reading with
//!   every share mode, so a writer is never blocked. A file index of zero (some network and
//!   FAT volumes) falls back to the head signature. The creation time alone would not do:
//!   Windows "tunnels" it, giving a file created within seconds under a deleted file's name
//!   the old file's creation time, which is exactly what a rename-and-replace looks like.
//! - **Head signature** (the fallback): an FNV-1a hash of the first
//!   [`HEAD_SIGNATURE_BYTES`] bytes, the window pinned the first time it is measured and
//!   never widened, so an append — which only ever adds bytes after the window — never
//!   moves it.
//!
//! The change time is deliberately not part of any identity: on Windows it moves on every
//! append, which would read as a rotation on every poll.
//!
//! Nothing here parses JSON or looks inside a line: this moves bytes.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::files::is_missing;
use crate::js;

/// Bytes pulled from disk in one `read`. Bounds the allocation, never the result.
const DEFAULT_CHUNK_BYTES: usize = 1 << 20;

/// Bytes hashed to identify a file when the platform gives no usable inode.
pub const HEAD_SIGNATURE_BYTES: u64 = 512;

const LF: u8 = b'\n';
const CR: u8 = b'\r';
const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// What makes a file the file an offset belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Identity {
    /// Device, inode (or file index) and birth time.
    Inode { device: u64, inode: u64, birth: i64 },
    /// A hash of the pinned head window. `bytes == 0` is the empty file.
    Head { bytes: u64, hash: u32 },
}

/// Everything one [`TranscriptTailer::read`] found.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TailerReadResult {
    /// Complete lines appended since the last read, in file order. Never an empty string.
    pub lines: Vec<String>,
    /// Bytes pulled off disk in this call. Zero when nothing was appended.
    pub bytes_read: u64,
    /// The file shrank or was replaced, and the offset restarted at zero.
    pub restarted: bool,
    /// The file does not exist (yet). Not an error.
    pub missing: bool,
    /// Size of the file as of this call.
    pub size: u64,
    /// `mtimeMs` of the file: Nazar's `lastWriteAt`.
    pub mtime_ms: Option<f64>,
}

/// How a tailer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailerOptions {
    /// Largest single `read`. Only affects allocation.
    pub chunk_bytes: usize,
    /// Most bytes one [`TranscriptTailer::read`] returns, however far behind it is. `None`
    /// means no cap, which is what the live watcher uses; the history reader caps at
    /// 4 MiB and loops.
    pub max_bytes_per_read: Option<u64>,
    /// Start at the end of the file rather than at byte zero.
    pub from_end: bool,
    /// Identify the file by its head signature even where the platform has an inode. Not
    /// in the TypeScript; it exists so the fallback path is tested on every platform.
    pub head_signature_only: bool,
}

impl Default for TailerOptions {
    fn default() -> Self {
        TailerOptions {
            chunk_bytes: DEFAULT_CHUNK_BYTES,
            max_bytes_per_read: None,
            from_end: false,
            head_signature_only: false,
        }
    }
}

/// One file, one offset. Construct it once per path and call [`read`](Self::read) as often
/// as you like: later calls cost only the appended bytes.
#[derive(Debug)]
pub struct TranscriptTailer {
    file: PathBuf,
    chunk_bytes: usize,
    max_bytes_per_read: u64,
    from_end: bool,
    head_signature_only: bool,
    offset: u64,
    pending: Vec<u8>,
    opened: bool,
    identity: Option<Identity>,
    head_bytes: u64,
    total_bytes: u64,
    passes: u64,
    restarts: u64,
}

impl TranscriptTailer {
    /// A tailer for one path. Nothing is opened until the first read.
    #[must_use]
    pub fn new(file: impl Into<PathBuf>, options: TailerOptions) -> Self {
        TranscriptTailer {
            file: file.into(),
            chunk_bytes: options.chunk_bytes.max(1),
            max_bytes_per_read: options.max_bytes_per_read.unwrap_or(u64::MAX).max(1),
            from_end: options.from_end,
            head_signature_only: options.head_signature_only,
            offset: 0,
            pending: Vec::new(),
            opened: false,
            identity: None,
            head_bytes: 0,
            total_bytes: 0,
            passes: 0,
            restarts: 0,
        }
    }

    /// The path this tailer reads.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Byte offset the next read starts at.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.offset
    }

    /// Total bytes pulled off disk, over all reads.
    #[must_use]
    pub fn bytes_read(&self) -> u64 {
        self.total_bytes
    }

    /// How many reads actually opened the file for its content.
    #[must_use]
    pub fn read_count(&self) -> u64 {
        self.passes
    }

    /// How many times the file shrank or was replaced under this tailer.
    #[must_use]
    pub fn restart_count(&self) -> u64 {
        self.restarts
    }

    /// True once the file has been read at least once.
    #[must_use]
    pub fn has_opened(&self) -> bool {
        self.opened
    }

    /// Forget the offset, the partial line and the identity. The next read starts over.
    pub fn reset(&mut self) {
        self.offset = 0;
        self.pending.clear();
        self.opened = false;
        self.identity = None;
        self.head_bytes = 0;
    }

    /// Read everything appended since the last call. Never fails: a missing file, a file
    /// that shrank and a file being written to are all ordinary answers.
    pub fn read(&mut self) -> TailerReadResult {
        let meta = match fs::metadata(&self.file) {
            Ok(meta) => meta,
            Err(error) => {
                let missing = is_missing(&error);
                if missing {
                    self.identity = None;
                }
                return TailerReadResult {
                    missing,
                    ..TailerReadResult::default()
                };
            }
        };
        let size = meta.len();
        let mtime_ms = meta.modified().ok().map(js::system_time_ms);
        let platform = if self.head_signature_only {
            None
        } else {
            platform_identity(&self.file, &meta)
        };
        let identity = match platform {
            Some(identity) => identity,
            None => self.head_signature(size),
        };

        let mut restarted = false;
        if size < self.offset
            || (self.opened && self.identity.is_some() && self.identity.as_ref() != Some(&identity))
        {
            self.offset = 0;
            self.pending.clear();
            self.opened = false;
            self.restarts += 1;
            restarted = true;
        }
        self.identity = Some(identity);

        let quiet = |restarted| TailerReadResult {
            restarted,
            size,
            mtime_ms,
            ..TailerReadResult::default()
        };

        if !self.opened && self.from_end {
            self.offset = size;
            self.opened = true;
            return quiet(restarted);
        }
        if size == self.offset {
            return quiet(restarted);
        }

        let ceiling = size.min(self.offset.saturating_add(self.max_bytes_per_read));
        let Ok(mut file) = File::open(&self.file) else {
            return quiet(restarted);
        };
        let mut data = Vec::new();
        let mut bytes_read: u64 = 0;
        if file.seek(SeekFrom::Start(self.offset)).is_ok() {
            let mut buffer = vec![0u8; self.chunk_bytes];
            while self.offset + bytes_read < ceiling {
                let want = (ceiling - self.offset - bytes_read).min(self.chunk_bytes as u64);
                match file.read(&mut buffer[..want as usize]) {
                    Ok(0) | Err(_) => break,
                    Ok(got) => {
                        data.extend_from_slice(&buffer[..got]);
                        bytes_read += got as u64;
                    }
                }
            }
        }

        self.opened = true;
        self.passes += 1;
        self.offset += bytes_read;
        self.total_bytes += bytes_read;

        if !self.pending.is_empty() {
            let mut joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(&data);
            data = joined;
        } else if self.offset - bytes_read == 0 && data.starts_with(&BOM) {
            data.drain(..BOM.len());
        }

        let mut lines = Vec::new();
        let mut start = 0;
        for (index, &byte) in data.iter().enumerate() {
            if byte != LF {
                continue;
            }
            let mut end = index;
            if end > start && data[end - 1] == CR {
                end -= 1;
            }
            if end > start {
                lines.push(String::from_utf8_lossy(&data[start..end]).into_owned());
            }
            start = index + 1;
        }
        self.pending = data.split_off(start.min(data.len()));

        TailerReadResult {
            lines,
            bytes_read,
            restarted,
            missing: false,
            size,
            mtime_ms,
        }
    }

    /// The identity when the platform gave none: a hash of the pinned head window.
    fn head_signature(&mut self, size: u64) -> Identity {
        let window = if self.head_bytes > 0 {
            self.head_bytes
        } else {
            HEAD_SIGNATURE_BYTES
        };
        let want = window.min(size);
        let empty = Identity::Head { bytes: 0, hash: 0 };
        if want == 0 {
            return empty;
        }
        let Ok(file) = File::open(&self.file) else {
            // Unreadable for a moment is not "a different file": keep what we had.
            return self.identity.clone().unwrap_or(empty);
        };
        let mut buffer = Vec::with_capacity(want as usize);
        if file.take(want).read_to_end(&mut buffer).is_err() || buffer.is_empty() {
            return empty;
        }
        let got = buffer.len() as u64;
        if self.head_bytes == 0 {
            self.head_bytes = got;
        }
        let mut hash: u32 = 0x811c_9dc5;
        for &byte in &buffer {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        Identity::Head { bytes: got, hash }
    }
}

#[cfg(unix)]
fn platform_identity(_file: &Path, meta: &fs::Metadata) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    let inode = meta.ino();
    if inode == 0 {
        return None;
    }
    let birth = meta
        .created()
        .ok()
        .map_or(0, |time| js::system_time_ms(time).trunc() as i64);
    Some(Identity::Inode {
        device: meta.dev(),
        inode,
        birth,
    })
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn platform_identity(file: &Path, _meta: &fs::Metadata) -> Option<Identity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let handle = File::open(file).ok()?;
    // SAFETY: an all-zero `BY_HANDLE_FILE_INFORMATION` is a valid value of a plain C
    // struct; the call fills it from a handle that `handle` keeps open for its duration.
    let info = unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle.as_raw_handle(), &mut info) == 0 {
            return None;
        }
        info
    };
    let inode = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if inode == 0 {
        return None;
    }
    // FILETIME: 100 ns ticks since 1601. Only equality matters here, so the ticks are
    // carried as they are rather than converted to an epoch.
    let birth = (u64::from(info.ftCreationTime.dwHighDateTime) << 32)
        | u64::from(info.ftCreationTime.dwLowDateTime);
    Some(Identity::Inode {
        device: u64::from(info.dwVolumeSerialNumber),
        inode,
        birth: birth as i64,
    })
}

#[cfg(not(any(unix, windows)))]
fn platform_identity(_file: &Path, _meta: &fs::Metadata) -> Option<Identity> {
    None
}
