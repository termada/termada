//! A bounded byte buffer that drops the oldest bytes when full.

use std::collections::VecDeque;

/// Output read while no daemon holds the pane, capped at a fixed size.
#[derive(Debug)]
pub(crate) struct Ring {
    bytes: VecDeque<u8>,
    cap: usize,
    dropped: u64,
}

impl Ring {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            cap,
            dropped: 0,
        }
    }

    /// Append, dropping the oldest bytes beyond the cap.
    pub(crate) fn push(&mut self, data: &[u8]) {
        let data = if data.len() > self.cap {
            self.dropped += (data.len() - self.cap) as u64;
            &data[data.len() - self.cap..]
        } else {
            data
        };
        let overflow = (self.bytes.len() + data.len()).saturating_sub(self.cap);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.dropped += overflow as u64;
        }
        self.bytes.extend(data);
    }

    /// The buffered bytes, oldest first.
    pub(crate) fn contents(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }

    /// Bytes dropped since the last clear.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Starts over with `bytes`, as an offer withdrawn gives them back.
    #[cfg(windows)]
    pub(crate) fn restore(&mut self, bytes: &[u8], dropped: u64) {
        self.bytes.clear();
        self.bytes.extend(bytes);
        self.dropped = dropped;
    }

    /// Forget everything after a daemon took the contents.
    pub(crate) fn clear(&mut self) {
        self.bytes.clear();
        self.dropped = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::Ring;

    #[test]
    fn ring_drops_oldest_and_counts() {
        const MB: usize = 1024 * 1024;
        let mut ring = Ring::new(4 * MB);
        let data: Vec<u8> = (0..5 * MB)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        for chunk in data.chunks(64 * 1024) {
            ring.push(chunk);
        }
        assert_eq!(ring.dropped(), MB as u64);
        assert_eq!(ring.contents(), data[MB..]);
    }

    #[test]
    fn single_push_larger_than_cap_keeps_the_tail() {
        let mut ring = Ring::new(4);
        ring.push(b"abcdefgh");
        assert_eq!(ring.contents(), b"efgh");
        assert_eq!(ring.dropped(), 4);
    }
}
