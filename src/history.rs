//! Persistent history of played Song Requests tracks (stored in `history.json`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const MAX_HISTORY_ENTRIES: usize = 200;

/// One played Song Requests track recorded in local history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub video_id: String,
    pub title: String,
    pub requester: String,
    pub duration_seconds: i64,
    pub played_at: DateTime<Utc>,
}

/// File-backed history list, newest entry first.
#[derive(Debug, Clone)]
pub struct TrackHistoryStore {
    path: PathBuf,
    entries: Vec<HistoryEntry>,
}

impl TrackHistoryStore {
    pub fn load(path: PathBuf) -> Self {
        let entries = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<HistoryEntry>>(&raw).ok())
            .unwrap_or_default();
        Self { path, entries }
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Records a played track at the top of history, deduplicating consecutive repeats.
    /// Returns `true` when a new entry was recorded.
    pub fn record(
        &mut self,
        video_id: String,
        title: String,
        requester: String,
        duration_seconds: i64,
    ) -> bool {
        let video_id = video_id.trim().to_owned();
        if video_id.is_empty() {
            return false;
        }
        if self
            .entries
            .first()
            .is_some_and(|head| head.video_id == video_id)
        {
            return false;
        }
        let clean_title = if title.trim().is_empty() {
            video_id.clone()
        } else {
            title.trim().to_owned()
        };
        self.entries.insert(
            0,
            HistoryEntry {
                video_id,
                title: clean_title,
                requester: requester.trim().to_owned(),
                duration_seconds: duration_seconds.max(0),
                played_at: Utc::now(),
            },
        );
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.truncate(MAX_HISTORY_ENTRIES);
        }
        let _ = self.save();
        true
    }

    pub fn clear(&mut self) -> Result<()> {
        self.entries.clear();
        self.save()
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.entries).context("serialize history")?;
        write_history_file(&self.path, json.as_bytes())
    }
}

fn write_history_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("history path has no parent")?;
    let tmp = parent.join(format!(".history.{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("rename {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn history_deduplicates_consecutive_and_persists() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("history.json");
        let mut store = TrackHistoryStore::load(path.clone());

        assert!(store.record("vid1".into(), "Track 1".into(), "alice".into(), 180));
        assert!(!store.record("vid1".into(), "Track 1".into(), "alice".into(), 180));
        assert!(store.record("vid2".into(), "Track 2".into(), "bob".into(), 210));
        assert!(store.record("vid1".into(), "Track 1".into(), "alice".into(), 180));

        assert_eq!(store.entries().len(), 3);
        assert_eq!(store.entries()[0].video_id, "vid1");
        assert_eq!(store.entries()[1].video_id, "vid2");

        let reloaded = TrackHistoryStore::load(path);
        assert_eq!(reloaded.entries().len(), 3);
        assert_eq!(reloaded.entries()[0].title, "Track 1");
        Ok(())
    }
}
