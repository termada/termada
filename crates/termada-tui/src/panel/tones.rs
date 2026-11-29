//! Caches syntax colours for the diff.

use super::*;

/// The tone cache's cap per client view.
pub const CACHE_BYTES: usize = 64 << 20;

/// Tones per file, the least recently used dropped first once over a byte
/// cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToneCache {
    pub(super) cap: usize,
    pub(super) bytes: usize,
    /// Most recently used last.
    pub(super) files: Vec<(PathBuf, FileTones)>,
}

impl ToneCache {
    /// An empty cache holding at most `cap` bytes of tones.
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            bytes: 0,
            files: Vec::new(),
        }
    }

    /// A file's tones.
    pub fn get(&self, path: &Path) -> Option<&FileTones> {
        self.files.iter().find(|(p, _)| p == path).map(|(_, t)| t)
    }

    /// Stores a file's tones as the most recent, dropping the least recent
    /// files while over the cap (never the one just stored).
    pub fn insert(&mut self, path: PathBuf, tones: FileTones) {
        self.remove(&path);
        self.bytes += tones_size(&tones);
        self.files.push((path, tones));
        while self.bytes > self.cap && self.files.len() > 1 {
            let (_, old) = self.files.remove(0);
            self.bytes -= tones_size(&old);
        }
    }

    /// Marks a file as just used.
    pub fn touch(&mut self, path: &Path) {
        if let Some(i) = self.files.iter().position(|(p, _)| p == path) {
            let entry = self.files.remove(i);
            self.files.push(entry);
        }
    }

    /// Forgets a file's tones.
    pub fn remove(&mut self, path: &Path) {
        if let Some(i) = self.files.iter().position(|(p, _)| p == path) {
            let (_, old) = self.files.remove(i);
            self.bytes -= tones_size(&old);
        }
    }
}

/// The memory a file's tones take, roughly.
pub fn tones_size(tones: &FileTones) -> usize {
    let side = |lines: &[Vec<ToneSpan>]| {
        std::mem::size_of_val(lines)
            + lines.iter().map(Vec::len).sum::<usize>() * std::mem::size_of::<ToneSpan>()
    };
    side(&tones.old)
        + side(&tones.new)
        + std::mem::size_of_val(tones.new_text.as_slice())
        + tones.new_text.iter().map(String::len).sum::<usize>()
}

/// A digest of a file's diff, to tell whether tones asked for it still
/// fit when they arrive.
pub fn fingerprint(file: &DiffFile) -> u64 {
    let mut hasher = DefaultHasher::new();
    file.hash(&mut hasher);
    hasher.finish()
}
