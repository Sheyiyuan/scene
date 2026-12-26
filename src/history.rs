//! Lightweight in-memory ring-buffer history (default 20 items) for captures and closed pins.
//!
//! Keeps zero external databases and zero disk clutter, allowing instant recovery of recently
//! captured regions or accidentally closed floating pins together with optional serialized
//! annotation payloads.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::image_io::RgbaImage;

/// Default maximum number of history items retained in memory.
pub const MAX_HISTORY: usize = 20;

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

/// Full cached history entry holding the RGBA image and optional serialized `AnnotationDoc`.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub id: u64,
    pub kind: HistoryKind,
    pub created_at_ms: u64,
    pub label: String,
    pub image: RgbaImage,
    pub annotations_json: Option<String>,
}

impl HistoryEntry {
    /// Build a lightweight [`HistorySummary`] describing this entry.
    pub fn summary(&self) -> HistorySummary {
        HistorySummary {
            id: self.id,
            kind: self.kind,
            width: self.image.width,
            height: self.image.height,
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
    next_id: u64,
    entries: VecDeque<HistoryEntry>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::new(MAX_HISTORY)
    }
}

impl HistoryStore {
    /// Create a history store retaining up to `capacity` most-recent entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            next_id: 1,
            entries: VecDeque::with_capacity(capacity),
        }
    }

    /// Push a new entry into the ring buffer, evicting the oldest entry if at capacity.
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

        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }

        self.entries.push_back(HistoryEntry {
            id,
            kind,
            created_at_ms: now_unix_ms(),
            label: label.into(),
            image,
            annotations_json,
        });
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

    /// Remove all cached entries while preserving monotonic ID allocation.
    pub fn clear(&mut self) {
        self.entries.clear();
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
}
