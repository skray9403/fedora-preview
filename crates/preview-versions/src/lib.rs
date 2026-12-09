//! Unprivileged per-file version snapshots backed by Linux `FICLONE` reflinks (Btrfs/XFS)
//! with automatic fallback to an immutable file copy when reflinks are unavailable.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Mechanism used to materialize a snapshot on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneStrategy {
    /// Zero-copy copy-on-write reflink via `ioctl(FICLONE)` (Btrfs, XFS, bcachefs).
    Reflink,
    /// Full byte copy fallback (non-CoW filesystem or cross-device `EXDEV`).
    Copy,
}

/// Metadata for a single stored file version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub id: String,
    pub path: PathBuf,
    pub timestamp_ms: u128,
    pub size_bytes: u64,
    pub strategy: CloneStrategy,
}

#[derive(Debug)]
pub enum VersionError {
    Io(io::Error),
    NotFound(String),
    InvalidTarget(PathBuf),
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::NotFound(id) => write!(f, "snapshot not found: {id}"),
            Self::InvalidTarget(p) => write!(f, "target is not a regular file: {}", p.display()),
        }
    }
}

impl std::error::Error for VersionError {}

impl From<io::Error> for VersionError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Manages copy-on-write file versions under a root directory.
#[derive(Debug, Clone)]
pub struct VersionStore {
    root: PathBuf,
}

impl VersionStore {
    /// Create a store rooted at an explicit directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create a store at `$XDG_DATA_HOME/fedora-preview/versions`
    /// (falling back to `$HOME/.local/share/fedora-preview/versions`).
    pub fn default_xdg() -> Result<Self, VersionError> {
        let base = if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            PathBuf::from(xdg)
        } else if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".local/share")
        } else {
            return Err(VersionError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "neither XDG_DATA_HOME nor HOME is set",
            )));
        };
        Ok(Self::new(base.join("fedora-preview").join("versions")))
    }

    /// Take an unprivileged snapshot of `target` before mutating it.
    pub fn snapshot(&self, target: &Path) -> Result<SnapshotMeta, VersionError> {
        let canonical = fs::canonicalize(target)?;
        let meta = fs::metadata(&canonical)?;
        if !meta.is_file() {
            return Err(VersionError::InvalidTarget(canonical));
        }

        let bucket = self.bucket_dir(&canonical);
        fs::create_dir_all(&bucket)?;

        let ts = now_ms();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{ts:016}_{seq:04}");
        let dst_path = bucket.join(format!("{id}.snap"));

        let strategy = clone_file_cow(&canonical, &dst_path)?;

        Ok(SnapshotMeta {
            id,
            path: dst_path,
            timestamp_ms: ts,
            size_bytes: meta.len(),
            strategy,
        })
    }

    /// List all stored snapshots for `target`, ordered newest first.
    pub fn list(&self, target: &Path) -> Result<Vec<SnapshotMeta>, VersionError> {
        let canonical = fs::canonicalize(target)?;
        let bucket = self.bucket_dir(&canonical);
        if !bucket.exists() {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        for entry in fs::read_dir(&bucket)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("snap") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(ts_part) = stem.split('_').next() else {
                continue;
            };
            let Ok(timestamp_ms) = ts_part.parse::<u128>() else {
                continue;
            };
            let size_bytes = entry.metadata()?.len();
            items.push(SnapshotMeta {
                id: stem.to_string(),
                path,
                timestamp_ms,
                size_bytes,
                strategy: CloneStrategy::Reflink,
            });
        }

        items.sort_by(|a, b| b.id.cmp(&a.id));
        Ok(items)
    }

    /// Restore `target` to `snapshot_id` atomically via a sibling temp file + rename.
    /// Automatically snapshots the current state of `target` first so restore is reversible.
    pub fn restore(&self, target: &Path, snapshot_id: &str) -> Result<SnapshotMeta, VersionError> {
        let canonical = fs::canonicalize(target)?;
        let snap_path = self.bucket_dir(&canonical).join(format!("{snapshot_id}.snap"));
        if !snap_path.is_file() {
            return Err(VersionError::NotFound(snapshot_id.to_string()));
        }

        // Preserve current state before overwriting.
        let safety_snap = self.snapshot(&canonical)?;

        let parent = canonical.parent().ok_or_else(|| {
            VersionError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target has no parent directory",
            ))
        })?;
        let tmp_name = format!(
            ".fedora-preview-restore-{}-{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_path = parent.join(tmp_name);

        if let Err(e) = clone_file_cow(&snap_path, &tmp_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }

        // Preserve original file permissions when possible.
        if let Ok(orig_perms) = fs::metadata(&canonical).map(|m| m.permissions()) {
            let _ = fs::set_permissions(&tmp_path, orig_perms);
        }

        if let Err(e) = fs::rename(&tmp_path, &canonical) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }

        Ok(safety_snap)
    }

    /// Prune old snapshots for `target`, keeping at most `keep_latest` and removing
    /// any snapshot older than `max_age`. Returns the number of deleted snapshots.
    pub fn prune(
        &self,
        target: &Path,
        keep_latest: usize,
        max_age: Option<Duration>,
    ) -> Result<usize, VersionError> {
        let snaps = self.list(target)?;
        let cutoff_ms = max_age.map(|d| now_ms().saturating_sub(d.as_millis()));
        let mut removed = 0usize;

        for (idx, snap) in snaps.into_iter().enumerate() {
            let exceeds_count = idx >= keep_latest;
            let exceeds_age = cutoff_ms.is_some_and(|cut| snap.timestamp_ms < cut);
            if exceeds_count || exceeds_age {
                if fs::remove_file(&snap.path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn bucket_dir(&self, canonical_target: &Path) -> PathBuf {
        let digest = fnv1a_128_hex(canonical_target.as_os_str().as_encoded_bytes());
        self.root.join(digest)
    }
}

/// Clone `src` to `dst` using `ioctl(FICLONE)` on Linux, falling back to an immutable
/// `fs::copy` when cross-device or on filesystems without reflink support.
fn clone_file_cow(src: &Path, dst: &Path) -> io::Result<CloneStrategy> {
    #[cfg(target_os = "linux")]
    {
        let src_file = File::open(src)?;
        let dst_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)?;

        match rustix::fs::ioctl_ficlone(&dst_file, &src_file) {
            Ok(()) => return Ok(CloneStrategy::Reflink),
            Err(errno) if is_reflink_unsupported(errno) => {
                drop(dst_file);
                let _ = fs::remove_file(dst);
            }
            Err(errno) => {
                drop(dst_file);
                let _ = fs::remove_file(dst);
                return Err(io::Error::from_raw_os_error(errno.raw_os_error()));
            }
        }
    }

    fs::copy(src, dst)?;
    Ok(CloneStrategy::Copy)
}

#[cfg(target_os = "linux")]
fn is_reflink_unsupported(err: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(
        err,
        Errno::OPNOTSUPP | Errno::XDEV | Errno::INVAL | Errno::NOSYS | Errno::PERM
    )
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Deterministic, zero-dependency 128-bit FNV-1a hex digest for bucket directory names.
fn fnv1a_128_hex(bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut hash = OFFSET;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "preview-versions-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn snapshot_list_restore_and_prune() {
        let root = temp_dir("roundtrip");
        let store = VersionStore::new(root.join("versions"));
        let doc = root.join("sample.txt");

        fs::write(&doc, b"v1 content").unwrap();
        let s1 = store.snapshot(&doc).unwrap();
        assert_eq!(s1.size_bytes, 10);

        fs::write(&doc, b"v2 updated content").unwrap();
        let s2 = store.snapshot(&doc).unwrap();
        assert_eq!(s2.size_bytes, 18);

        let listed = store.list(&doc).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, s2.id);
        assert_eq!(listed[1].id, s1.id);

        // Restore v1; current v2 is automatically snapshotted first.
        let safety = store.restore(&doc, &s1.id).unwrap();
        assert_eq!(fs::read(&doc).unwrap(), b"v1 content");
        assert_eq!(safety.size_bytes, 18);
        assert_eq!(store.list(&doc).unwrap().len(), 3);

        // Prune down to latest 1 snapshot.
        let removed = store.prune(&doc, 1, None).unwrap();
        assert_eq!(removed, 2);
        assert_eq!(store.list(&doc).unwrap().len(), 1);

        let _ = fs::remove_dir_all(&root);
    }
}
