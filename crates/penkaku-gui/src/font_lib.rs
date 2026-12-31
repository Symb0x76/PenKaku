//! Immutable snapshot shared by the UI and background loaders. A new scan replaces it as a unit.

use std::collections::HashMap;
use std::path::PathBuf;

use penkaku_core::font::Font;
use penkaku_core::font::library::{FontLibrary, LibEntry};
use penkaku_core::{Error, Result};

use crate::font_preview::FontSummary;

pub struct LocalFont {
    pub id: i64,
    pub name: String,
    pub entry: LibEntry,
}

impl LocalFont {
    pub fn summary(&self) -> FontSummary {
        match self.entry.load() {
            Ok((font, _)) => FontSummary::new(&font, &self.name),
            Err(e) => {
                log::warn!("reading {}: {e}", self.entry.path.display());
                FontSummary::default()
            }
        }
    }
}

pub struct LibraryStore {
    pub library: FontLibrary,
    entries: Vec<LocalFont>,
    by_id: HashMap<i64, usize>,
}

impl LibraryStore {
    pub fn new(library: FontLibrary) -> Self {
        let _ = std::fs::create_dir_all(&library.default_dir);
        let entries: Vec<_> = library.scan().into_iter().map(|entry| LocalFont {
            id: entry.key.local_id(),
            name: entry.display_name().into_owned(),
            entry,
        }).collect();
        let by_id = entries.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        Self { library, entries, by_id }
    }

    pub fn list(&self) -> &[LocalFont] {
        &self.entries
    }

    pub fn index_of(&self, id: i64) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    pub fn get(&self, id: i64) -> Option<&LocalFont> {
        self.index_of(id).map(|i| &self.entries[i])
    }

    pub fn name_of(&self, id: i64) -> Option<String> {
        self.get(id).map(|f| f.name.clone())
    }

    /// The first local font called `name`.
    pub fn id_of(&self, name: &str) -> Option<i64> {
        self.entries.iter().find(|f| f.name == name).map(|f| f.id)
    }

    pub fn dir(&self) -> PathBuf {
        self.library.default_dir.clone()
    }

    pub fn load(&self, id: i64) -> Result<Font> {
        let f = self.get(id).ok_or_else(|| Error::Font(format!("font {id} is not in the library")))?;
        Ok(f.entry.load()?.0)
    }

    /// Only content-derived keys identify unchanged bytes. A legacy ID can be overwritten
    /// in place, and a filename change can change the preview of an unnamed font.
    pub fn retain_summaries(&self, previous: &Self, summaries: &mut HashMap<i64, FontSummary>) {
        summaries.retain(|&id, summary| {
            let Some((old, new)) = previous.get(id).zip(self.get(id)) else { return false };
            !summary.chars.is_empty() && new.entry.key.cloud_id().is_none()
                && old.entry.key == new.entry.key && old.name == new.name
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use penkaku_core::font::svg::{self, FontMeta, FontSource};

    #[test]
    fn refresh_reuses_only_unchanged_content_and_display_name() {
        let dir = std::env::temp_dir().join(format!("penkaku-snapshot-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let lib = FontLibrary::new(dir.clone(), vec![]);
        let font = Font::from_json(include_bytes!("../../penkaku-core/tests/fixtures/font_fixture.json")).unwrap();
        lib.save_cloud(1, "legacy", &font).unwrap();
        for name in ["keep", "remove", "retry", ""] {
            let meta = FontMeta { name: name.into(), source: FontSource::Imported };
            let stem = if name.is_empty() { "old" } else { name };
            std::fs::write(dir.join(format!("{stem}.svg")), svg::write(&font, &meta)).unwrap();
        }
        let old = LibraryStore::new(lib.clone());
        let mut summaries: HashMap<_, _> = old.list().iter().map(|f| (f.id, f.summary())).collect();
        summaries.insert(old.id_of("retry").unwrap(), FontSummary::default());
        std::fs::rename(dir.join("old.svg"), dir.join("new.svg")).unwrap();
        std::fs::remove_file(dir.join("remove.svg")).unwrap();
        let new = LibraryStore::new(lib);
        new.retain_summaries(&old, &mut summaries);
        assert_eq!(summaries.len(), 1);
        assert!(summaries.contains_key(&new.id_of("keep").unwrap()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
