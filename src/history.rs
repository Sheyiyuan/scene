//! Lightweight in-memory ring-buffer history (default 20 items) for captures and closed pins.
//!
//! Keeps zero external databases and zero disk clutter, allowing instant recovery of recently
//! captured regions or accidentally closed floating pins together with optional serialized
//! annotation payloads.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::image_io::{ImageIoError, RgbaImage};

/// Default maximum number of history items retained in memory.
pub const MAX_HISTORY: usize = 20;

/// Default hard memory quota for cached history payloads (128 MiB).
pub const DEFAULT_MAX_BYTES: usize = 128 * 1024 * 1024;

/// Origin category of a cached history entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryKind {
    Capture,
    ClosedPin,
}

/// Lightweight metadata summary for UI lists and tray/IPC queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySummary {
    pub id: u64,
    pub kind: HistoryKind,
    pub width: u32,
    pub height: u32,
    pub created_at_ms: u64,
    pub label: String,
    pub has_annotations: bool,
}

#[derive(Debug, Clone)]
enum StoredImage {
    Png(Vec<u8>),
    Raw(RgbaImage),
}

impl StoredImage {
    fn from_rgba(image: RgbaImage) -> Self {
        match image.encode_png() {
            Ok(bytes) => Self::Png(bytes),
            Err(_) => Self::Raw(image),
        }
    }

    fn decode(&self) -> Result<RgbaImage, ImageIoError> {
        match self {
            Self::Png(bytes) => RgbaImage::decode_png(bytes),
            Self::Raw(image) => Ok(image.clone()),
        }
    }

    fn byte_len(&self) -> usize {
        match self {
            Self::Png(bytes) => bytes.len(),
            Self::Raw(image) => image.pixels.len(),
        }
    }

    fn is_compressed(&self) -> bool {
        matches!(self, Self::Png(_))
    }
}

/// Full cached history entry holding compressed PNG bytes (or raw fallback) and optional
/// serialized `AnnotationDoc`.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub id: u64,
    pub kind: HistoryKind,
    pub width: u32,
    pub height: u32,
    pub created_at_ms: u64,
    pub label: String,
    image: StoredImage,
    pub annotations_json: Option<String>,
}

impl HistoryEntry {
    /// Decode the stored image back into a straight-alpha [`RgbaImage`].
    pub fn decode_image(&self) -> Result<RgbaImage, ImageIoError> {
        self.image.decode()
    }

    /// Approximate heap bytes retained by this entry (image payload + metadata strings).
    pub fn memory_bytes(&self) -> usize {
        self.image.byte_len()
            + self.label.len()
            + self.annotations_json.as_ref().map_or(0, String::len)
    }

    /// Returns `true` when the image payload is stored as compressed PNG bytes.
    pub fn is_compressed(&self) -> bool {
        self.image.is_compressed()
    }

    /// Build a lightweight [`HistorySummary`] describing this entry without decoding pixels.
    pub fn summary(&self) -> HistorySummary {
        HistorySummary {
            id: self.id,
            kind: self.kind,
            width: self.width,
            height: self.height,
            created_at_ms: self.created_at_ms,
            label: self.label.clone(),
            has_annotations: self
                .annotations_json
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
        }
    }
}

/// Bounded in-memory FIFO ring store retaining the most recent screenshots and closed pins.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    capacity: usize,
    max_bytes: usize,
    total_bytes: usize,
    next_id: u64,
    entries: VecDeque<HistoryEntry>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::with_limits(MAX_HISTORY, DEFAULT_MAX_BYTES)
    }
}

impl HistoryStore {
    /// Create a history store retaining up to `capacity` most-recent entries under
    /// [`DEFAULT_MAX_BYTES`].
    pub fn new(capacity: usize) -> Self {
        Self::with_limits(capacity, DEFAULT_MAX_BYTES)
    }

    /// Create a history store bounded by both entry count (`capacity`) and total payload bytes
    /// (`max_bytes`; `0` disables the byte quota).
    pub fn with_limits(capacity: usize, max_bytes: usize) -> Self {
        Self {
            capacity,
            max_bytes,
            total_bytes: 0,
            next_id: 1,
            entries: VecDeque::with_capacity(capacity),
        }
    }

    fn pop_oldest(&mut self) {
        if let Some(evicted) = self.entries.pop_front() {
            self.total_bytes = self.total_bytes.saturating_sub(evicted.memory_bytes());
        }
    }

    /// Push a new entry into the ring buffer, evicting oldest entries to respect both `capacity`
    /// and `max_bytes`.
    ///
    /// If a single newly pushed entry exceeds `max_bytes` on its own, all older entries are
    /// evicted while the newest entry is still retained so history never stays permanently empty.
    ///
    /// Returns the monotonically increasing entry ID assigned to this record.
    pub fn push(
        &mut self,
        kind: HistoryKind,
        label: impl Into<String>,
        image: RgbaImage,
        annotations_json: Option<String>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        if self.capacity == 0 {
            return id;
        }

        let width = image.width;
        let height = image.height;
        let entry = HistoryEntry {
            id,
            kind,
            width,
            height,
            created_at_ms: now_unix_ms(),
            label: label.into(),
            image: StoredImage::from_rgba(image),
            annotations_json,
        };
        let entry_bytes = entry.memory_bytes();

        while self.entries.len() >= self.capacity {
            self.pop_oldest();
        }
        if self.max_bytes > 0 {
            while !self.entries.is_empty()
                && self.total_bytes.saturating_add(entry_bytes) > self.max_bytes
            {
                self.pop_oldest();
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(entry_bytes);
        self.entries.push_back(entry);
        id
    }

    /// Return the most recently pushed entry, if any.
    pub fn latest(&self) -> Option<&HistoryEntry> {
        self.entries.back()
    }

    /// Look up an entry by its unique monotonic `id`.
    pub fn get(&self, id: u64) -> Option<&HistoryEntry> {
        self.entries.iter().rev().find(|entry| entry.id == id)
    }

    /// List summaries for all retained entries ordered newest-first.
    pub fn list_summaries(&self) -> Vec<HistorySummary> {
        self.entries
            .iter()
            .rev()
            .map(HistoryEntry::summary)
            .collect()
    }

    /// Number of currently stored entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entries are stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Maximum number of entries retained before evicting the oldest.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total payload bytes currently retained across all stored entries.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Hard byte quota configured for this store (`0` means unlimited bytes).
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Remove all cached entries while preserving monotonic ID allocation.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_image(w: u32, h: u32, fill: u8) -> RgbaImage {
        let pixels = vec![fill; (w * h * 4) as usize];
        RgbaImage::new(w, h, pixels).unwrap()
    }

    #[test]
    fn default_capacity_is_20_and_ring_evicts_oldest() {
        let mut store = HistoryStore::default();
        assert_eq!(store.capacity(), MAX_HISTORY);
        assert_eq!(MAX_HISTORY, 20);
        assert!(store.is_empty());
        assert!(store.latest().is_none());

        for i in 1..=25u32 {
            let id = store.push(
                if i % 2 == 0 {
                    HistoryKind::ClosedPin
                } else {
                    HistoryKind::Capture
                },
                format!("item-{i}"),
                dummy_image(i, 2, i as u8),
                None,
            );
            assert_eq!(id, u64::from(i));
        }

        assert_eq!(store.len(), 20);
        assert!(!store.is_empty());

        // Oldest 5 entries (IDs 1..=5) must have been evicted.
        for evicted_id in 1..=5 {
            assert!(store.get(evicted_id).is_none());
        }
        // IDs 6..=25 must remain intact.
        for retained_id in 6..=25 {
            let entry = store.get(retained_id).expect("entry should be retained");
            assert_eq!(entry.label, format!("item-{retained_id}"));
        }

        assert_eq!(store.latest().unwrap().id, 25);
    }

    #[test]
    fn list_summaries_returns_newest_first_and_tracks_annotations_flag() {
        let mut store = HistoryStore::new(5);
        let id1 = store.push(HistoryKind::Capture, "plain", dummy_image(10, 20, 1), None);
        let id2 = store.push(
            HistoryKind::ClosedPin,
            "blank-json",
            dummy_image(30, 40, 2),
            Some("   ".to_string()),
        );
        let id3 = store.push(
            HistoryKind::ClosedPin,
            "annotated",
            dummy_image(50, 60, 3),
            Some(r#"{"items":[{"kind":"rect"}]}"#.to_string()),
        );

        let summaries = store.list_summaries();
        assert_eq!(summaries.len(), 3);
        assert_eq!(summaries[0].id, id3);
        assert_eq!(summaries[0].kind, HistoryKind::ClosedPin);
        assert_eq!((summaries[0].width, summaries[0].height), (50, 60));
        assert!(summaries[0].has_annotations);

        assert_eq!(summaries[1].id, id2);
        assert!(!summaries[1].has_annotations);

        assert_eq!(summaries[2].id, id1);
        assert_eq!(summaries[2].kind, HistoryKind::Capture);
        assert!(!summaries[2].has_annotations);

        // Verify summary JSON round-trip.
        let json = serde_json::to_string(&summaries).unwrap();
        let decoded: Vec<HistorySummary> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, summaries);
    }

    #[test]
    fn clear_empties_store_and_preserves_monotonic_ids() {
        let mut store = HistoryStore::new(3);
        let id1 = store.push(HistoryKind::Capture, "a", dummy_image(2, 2, 10), None);
        let id2 = store.push(HistoryKind::Capture, "b", dummy_image(2, 2, 20), None);
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert!(store.latest().is_none());
        assert!(store.get(id1).is_none());

        let id3 = store.push(HistoryKind::ClosedPin, "c", dummy_image(4, 4, 30), None);
        assert_eq!(id3, 3);
        assert_eq!(store.latest().unwrap().id, 3);
    }

    fn noisy_image(w: u32, h: u32, seed: u32) -> RgbaImage {
        let mut state = seed.wrapping_add(0x9E37_79B9);
        let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w * h) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            pixels.extend_from_slice(&[
                (state & 0xFF) as u8,
                ((state >> 8) & 0xFF) as u8,
                ((state >> 16) & 0xFF) as u8,
                255,
            ]);
        }
        RgbaImage::new(w, h, pixels).unwrap()
    }

    fn assert_total_bytes_consistent(store: &HistoryStore) {
        let summed: usize = store.entries.iter().map(HistoryEntry::memory_bytes).sum();
        assert_eq!(store.total_bytes(), summed);
    }

    #[test]
    fn png_compression_roundtrips_losslessly_and_falls_back_to_raw() {
        let mut store = HistoryStore::default();
        assert_eq!(store.max_bytes(), DEFAULT_MAX_BYTES);
        assert_eq!(DEFAULT_MAX_BYTES, 128 * 1024 * 1024);

        let mut pixels = Vec::with_capacity(64 * 32 * 4);
        for y in 0..32u8 {
            for x in 0..64u8 {
                pixels.extend_from_slice(&[
                    x.wrapping_mul(4),
                    y.wrapping_mul(8),
                    x ^ y,
                    200u8.saturating_add(y),
                ]);
            }
        }
        let original = RgbaImage::new(64, 32, pixels).unwrap();
        let raw_len = original.pixels.len();

        let id = store.push(HistoryKind::Capture, "grad", original.clone(), None);
        let entry = store.get(id).unwrap();
        assert!(entry.is_compressed());
        assert_eq!((entry.width, entry.height), (64, 32));
        assert!(entry.memory_bytes() < raw_len);
        assert_eq!(entry.decode_image().unwrap(), original);
        assert_total_bytes_consistent(&store);

        // Encoding an invalid 0x0 image fails and falls back cleanly to Raw(RgbaImage).
        let invalid = RgbaImage {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
        let fallback_id = store.push(HistoryKind::Capture, "raw-fallback", invalid.clone(), None);
        let fallback = store.get(fallback_id).unwrap();
        assert!(!fallback.is_compressed());
        assert_eq!((fallback.width, fallback.height), (0, 0));
        assert_eq!(fallback.memory_bytes(), "raw-fallback".len());
        assert_eq!(fallback.decode_image().unwrap(), invalid);
        assert_total_bytes_consistent(&store);
    }

    #[test]
    fn byte_quota_evicts_oldest_entries() {
        let mut probe = HistoryStore::new(1);
        let probe_id = probe.push(HistoryKind::Capture, "n0", noisy_image(24, 24, 1), None);
        let sample_bytes = probe.get(probe_id).unwrap().memory_bytes();
        assert!(sample_bytes > 500);

        // Allow roughly 2 entries worth of bytes, while count capacity is much larger.
        let max_bytes = sample_bytes * 2 + 128;
        let mut store = HistoryStore::with_limits(10, max_bytes);
        assert_eq!(store.max_bytes(), max_bytes);

        for i in 1..=4u32 {
            store.push(
                HistoryKind::Capture,
                format!("n{i}"),
                noisy_image(24, 24, i + 10),
                None,
            );
            assert!(store.total_bytes() <= store.max_bytes());
            assert_total_bytes_consistent(&store);
        }

        assert_eq!(store.len(), 2);
        assert!(store.get(1).is_none());
        assert!(store.get(2).is_none());
        assert!(store.get(3).is_some());
        assert!(store.get(4).is_some());
    }

    #[test]
    fn oversized_single_entry_retains_latest_item() {
        let mut store = HistoryStore::with_limits(5, 32);
        let img1 = noisy_image(16, 16, 1);
        let img2 = noisy_image(20, 20, 2);

        let id1 = store.push(HistoryKind::Capture, "first-oversized", img1, None);
        assert_eq!(store.len(), 1);
        assert_eq!(store.latest().unwrap().id, id1);
        assert!(store.total_bytes() > store.max_bytes());
        assert_total_bytes_consistent(&store);

        let id2 = store.push(
            HistoryKind::ClosedPin,
            "second-oversized",
            img2.clone(),
            Some(r#"{"items":[]}"#.to_owned()),
        );
        assert_eq!(store.len(), 1);
        assert!(store.get(id1).is_none());
        let latest = store.latest().unwrap();
        assert_eq!(latest.id, id2);
        assert_eq!(store.total_bytes(), latest.memory_bytes());
        assert_eq!(latest.decode_image().unwrap(), img2);
        assert_total_bytes_consistent(&store);
    }

    #[test]
    fn total_bytes_stays_accurate_across_push_evict_and_clear() {
        // Zero capacity retains nothing and keeps total_bytes at 0.
        let mut zero_cap = HistoryStore::with_limits(0, DEFAULT_MAX_BYTES);
        let id = zero_cap.push(HistoryKind::Capture, "ignored", dummy_image(4, 4, 1), None);
        assert_eq!(id, 1);
        assert!(zero_cap.is_empty());
        assert_eq!(zero_cap.total_bytes(), 0);

        // Zero max_bytes disables byte quota while enforcing capacity.
        let mut unlimited_bytes = HistoryStore::with_limits(2, 0);
        for i in 1..=5u32 {
            unlimited_bytes.push(
                HistoryKind::ClosedPin,
                format!("cap-{i}"),
                noisy_image(16, 16, i),
                Some(format!(r#"{{"n":{i}}}"#)),
            );
            assert_total_bytes_consistent(&unlimited_bytes);
        }
        assert_eq!(unlimited_bytes.len(), 2);

        // Mixed capacity + byte-quota pushes followed by clear and reuse.
        let mut store = HistoryStore::with_limits(4, 4096);
        for i in 1..=8u32 {
            let ann = (i % 2 == 0).then(|| format!(r#"{{"idx":{i}}}"#));
            store.push(
                HistoryKind::Capture,
                format!("entry-{i}"),
                noisy_image(18, 18, i * 7),
                ann,
            );
            assert_total_bytes_consistent(&store);
        }
        assert!(store.total_bytes() > 0);

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.total_bytes(), 0);
        assert_total_bytes_consistent(&store);

        let after_clear = store.push(
            HistoryKind::Capture,
            "fresh",
            dummy_image(8, 8, 42),
            Some("{\"v\":1}".to_owned()),
        );
        assert_eq!(
            store.total_bytes(),
            store.get(after_clear).unwrap().memory_bytes()
        );
        assert_total_bytes_consistent(&store);
    }
}
