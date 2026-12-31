//! The font library: handwriting fonts as plain SVG font files in folders the user can find,
//! back up and share. One default folder (`Documents/penkaku/Fonts`, movable) plus any number
//! of extra folders (a network share, a USB stick). Folders are scanned, not indexed, so a file
//! dropped into a folder is a font; [`watch`] reports changes while the app runs.
//!
//! System TTF/OTF fonts are deliberately not scanned: they are filled outlines, not pen strokes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Font;
use super::svg::{self, FontMeta, FontSource};
use crate::font_store::FontStore;
use crate::{Error, Result};

/// Identifies a font across folders and machines: `cloud:<id>` for a local SVG with a ChiXie ID, else
/// `sha:<12 hex>` of the file's bytes (the same file is the same font wherever it sits).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FontKey(pub String);

impl FontKey {
    pub fn cloud(id: i64) -> Self {
        Self(format!("cloud:{id}"))
    }

    pub fn cloud_id(&self) -> Option<i64> {
        self.0.strip_prefix("cloud:")?.parse().ok()
    }

    /// A number standing for this key in the app: the cloud id (positive), or minus the 48-bit
    /// hash for other fonts. [`FontKey::from_local_id`] maps it back.
    pub fn local_id(&self) -> i64 {
        if let Some(id) = self.cloud_id() {
            return id;
        }
        -self.0.strip_prefix("sha:").and_then(|h| i64::from_str_radix(h, 16).ok()).unwrap_or(0).max(1)
    }

    pub fn from_local_id(id: i64) -> Self {
        if id >= 0 { Self::cloud(id) } else { Self(format!("sha:{:012x}", id.unsigned_abs())) }
    }

    fn of(meta: &FontMeta, bytes: &[u8]) -> Self {
        match meta.source {
            FontSource::Cloud { id } => Self::cloud(id),
            _ => {
                let h = Sha256::digest(bytes);
                Self(format!("sha:{}", h.iter().take(6).map(|b| format!("{b:02x}")).collect::<String>()))
            }
        }
    }
}

impl std::fmt::Display for FontKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One font found in the library.
#[derive(Debug, Clone, PartialEq)]
pub struct LibEntry {
    pub key: FontKey,
    pub meta: FontMeta,
    pub chars: usize,
    /// The file used (first folder in scan order: default folder, then extra folders).
    pub path: PathBuf,
    /// Other copies of the same font in other folders.
    pub copies: Vec<PathBuf>,
}

impl LibEntry {
    pub fn display_name(&self) -> std::borrow::Cow<'_, str> {
        if self.meta.name.is_empty() {
            self.path.file_stem().unwrap_or_default().to_string_lossy()
        } else {
            self.meta.name.as_str().into()
        }
    }

    /// Load the first readable copy from this scan, without rescanning the library.
    pub fn load(&self) -> Result<(Font, FontMeta)> {
        let mut last = svg::read_file(&self.path);
        for path in &self.copies {
            if last.is_ok() {
                return last;
            }
            last = svg::read_file(path);
        }
        last
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontLibrary {
    pub default_dir: PathBuf,
    pub extra_dirs: Vec<PathBuf>,
}

/// `Documents/penkaku/Fonts` (Windows `%USERPROFILE%\Documents`, macOS `~/Documents`, Linux
/// `$XDG_DOCUMENTS_DIR`); the home folder when there is no documents folder.
pub fn default_dir() -> PathBuf {
    let dirs = directories::UserDirs::new();
    let docs = dirs.as_ref().and_then(|d| d.document_dir().map(Path::to_path_buf)).or_else(|| dirs.as_ref().map(|d| d.home_dir().to_path_buf()));
    docs.unwrap_or_else(|| PathBuf::from(".")).join("penkaku").join("Fonts")
}

impl FontLibrary {
    pub fn new(default_dir: PathBuf, extra_dirs: Vec<PathBuf>) -> Self {
        Self { default_dir, extra_dirs }
    }

    fn dirs(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.default_dir).chain(&self.extra_dirs)
    }

    /// Every font in every folder, sorted by name; a font found twice is listed once with its
    /// other copies. Unreadable files are skipped.
    pub fn scan(&self) -> Vec<LibEntry> {
        let mut fonts: Vec<_> = self.scan_by_key().into_values().collect();
        fonts.sort_by(|a, b| a.meta.name.cmp(&b.meta.name).then_with(|| a.key.cmp(&b.key)));
        fonts
    }

    fn scan_by_key(&self) -> BTreeMap<FontKey, LibEntry> {
        let mut by_key: BTreeMap<FontKey, LibEntry> = BTreeMap::new();
        for dir in self.dirs() {
            for path in svg_files(dir) {
                let Some((key, meta, chars)) = scan_file(&path) else { continue };
                match by_key.get_mut(&key) {
                    Some(e) => e.copies.push(path),
                    None => {
                        by_key.insert(key.clone(), LibEntry { key, meta, chars, path, copies: Vec::new() });
                    }
                }
            }
        }
        by_key
    }

    pub fn find(&self, key: &FontKey) -> Option<LibEntry> {
        self.scan_by_key().remove(key)
    }

    /// Load a font's glyphs (from its first copy that parses).
    pub fn load(&self, key: &FontKey) -> Result<(Font, FontMeta)> {
        self.find(key).ok_or_else(|| Error::Font(format!("font {key} is not in the library")))?.load()
    }

    /// Store a local font as `<name>.svg`, preserving its original ChiXie ID for existing documents.
    pub fn save_cloud(&self, id: i64, name: &str, font: &Font) -> Result<PathBuf> {
        let existing = svg_files(&self.default_dir).into_iter().find(|p| {
            scan_file(p).is_some_and(|(key, ..)| key.cloud_id() == Some(id))
        });
        self.write_cloud(id, name, font, existing)
    }

    fn write_cloud(&self, id: i64, name: &str, font: &Font, existing: Option<PathBuf>) -> Result<PathBuf> {
        let meta = FontMeta { name: name.to_string(), source: FontSource::Cloud { id } };
        let path = existing.unwrap_or_else(|| unique_path(&self.default_dir, name, Some(id)));
        write_atomic(&path, svg::write(font, &meta).as_bytes())?;
        Ok(path)
    }

    /// Copy `.svg` font files, or the `.svg` files inside `.zip` archives, into the default folder.
    /// Files that are not SVG fonts are skipped. Returns the keys of the imported fonts.
    pub fn import(&self, paths: &[PathBuf]) -> Result<Vec<FontKey>> {
        let mut known: BTreeSet<_> = self.scan_by_key().into_keys().collect();
        let mut keys = Vec::new();
        let mut add = |name: &str, bytes: Vec<u8>| -> Result<()> {
            let Some((meta, _)) = svg::read_meta(&bytes) else { return Ok(()) };
            let key = FontKey::of(&meta, &bytes);
            if known.insert(key.clone()) {
                let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("font");
                write_atomic(&unique_path(&self.default_dir, stem, None), &bytes)?;
            }
            keys.push(key);
            Ok(())
        };
        for p in paths {
            let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            match ext.as_deref() {
                Some("svg") => add(&p.file_name().unwrap_or_default().to_string_lossy(), std::fs::read(p)?)?,
                Some("zip") => {
                    let mut z = zip::ZipArchive::new(std::fs::File::open(p)?).map_err(|e| Error::Font(format!("zip: {e}")))?;
                    for i in 0..z.len() {
                        let mut f = z.by_index(i).map_err(|e| Error::Font(format!("zip: {e}")))?;
                        let name = f.name().map_err(|e| Error::Font(format!("zip: {e}")))?.to_string();
                        if !name.to_ascii_lowercase().ends_with(".svg") || f.is_dir() {
                            continue;
                        }
                        let mut bytes = Vec::new();
                        f.read_to_end(&mut bytes)?;
                        add(&name, bytes)?;
                    }
                }
                _ => {}
            }
        }
        Ok(keys)
    }

    /// Export fonts: one font to `dest` as an `.svg`; several (or a `.zip` dest) as a ZIP.
    pub fn export(&self, keys: &[FontKey], dest: &Path) -> Result<()> {
        let all = self.scan_by_key();
        // Resolve every requested key before touching the destination. A missing font
        // must not turn a single SVG export into an empty ZIP or silently shorten a batch.
        let files = keys.iter().map(|key| {
            all.get(key).ok_or_else(|| Error::Font(format!("font {key} is not in the library")))
        }).collect::<Result<Vec<_>>>()?;
        let zipped = dest.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if let ([one], false) = (files.as_slice(), zipped) {
            std::fs::copy(&one.path, dest)?;
            return Ok(());
        }
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut names = BTreeSet::new();
        for e in files {
            let base = e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let mut name = base.clone();
            for n in 2.. {
                if !names.contains(&name) {
                    break;
                }
                name = format!("{n}-{base}");
            }
            z.start_file(&name, opt).map_err(|e| Error::Font(format!("zip: {e}")))?;
            z.write_all(&std::fs::read(&e.path)?)?;
            names.insert(name);
        }
        let bytes = z.finish().map_err(|e| Error::Font(format!("zip: {e}")))?.into_inner();
        write_atomic(dest, &bytes)
    }

    /// Delete the font's file in the default folder (copies in extra folders belong to whoever
    /// shares that folder and are left alone). Returns whether a file was deleted.
    pub fn remove(&self, key: &FontKey) -> Result<bool> {
        let Some(e) = self.find(key) else { return Ok(false) };
        let mine: Vec<&PathBuf> = std::iter::once(&e.path).chain(&e.copies).filter(|p| p.parent() == Some(self.default_dir.as_path())).collect();
        for p in &mine {
            std::fs::remove_file(p)?;
        }
        Ok(!mine.is_empty())
    }

    /// Move every font of the default folder to `new_dir` (which becomes the default folder):
    /// copy, check each copy reads back, then delete the originals.
    pub fn move_default(&self, new_dir: &Path) -> Result<FontLibrary> {
        std::fs::create_dir_all(new_dir)?;
        let mut moved = Vec::new();
        for src in svg_files(&self.default_dir) {
            let bytes = std::fs::read(&src)?;
            let name = src.file_stem().and_then(|s| s.to_str()).unwrap_or("font");
            let dst = unique_path(new_dir, name, None);
            write_atomic(&dst, &bytes)?;
            if std::fs::read(&dst)? != bytes {
                return Err(Error::Font(format!("copy of {} differs; nothing deleted", src.display())));
            }
            moved.push(src);
        }
        for src in moved {
            std::fs::remove_file(src)?;
        }
        Ok(FontLibrary { default_dir: new_dir.to_path_buf(), extra_dirs: self.extra_dirs.clone() })
    }

    /// One-time migration from the pre-M4 store (`<config>/fonts/index.json` + `<id>.json`):
    /// every font becomes an SVG in the default folder, then the old folder is renamed
    /// `fonts.migrated` (kept, never deleted). Returns how many fonts moved; 0 when there is
    /// nothing to migrate.
    pub fn migrate_store(&self, old_dir: &Path) -> Result<usize> {
        if !old_dir.join("index.json").exists() {
            return Ok(0);
        }
        let store = FontStore::new(old_dir.to_path_buf());
        // Scan the writable folder once. Shared copies must never be overwritten.
        let local = Self::new(self.default_dir.clone(), Vec::new());
        let mut paths: BTreeMap<_, _> = local.scan_by_key().into_values()
            .filter_map(|e| Some((e.key.cloud_id()?, e.path))).collect();
        let mut n = 0;
        for f in store.list() {
            if let Ok(font) = store.load(f.id) {
                let path = self.write_cloud(f.id, &f.name, &font, paths.remove(&f.id))?;
                paths.insert(f.id, path);
                n += 1;
            }
        }
        let mut target = old_dir.with_file_name("fonts.migrated");
        for k in 2.. {
            if !target.exists() {
                break;
            }
            target = old_dir.with_file_name(format!("fonts.migrated.{k}"));
        }
        std::fs::rename(old_dir, target)?;
        Ok(n)
    }
}

/// Key, metadata and char count of one file. Our files carry all three in `<metadata>` at the
/// top, so only the first 64 KB is read; other fonts are read whole (their key is a hash).
fn scan_file(path: &Path) -> Option<(FontKey, FontMeta, usize)> {
    const HEADER: usize = 64 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(HEADER);
    (&mut file).take(HEADER as u64).read_to_end(&mut bytes).ok()?;
    if bytes.len() == HEADER {
        // The prefix may end inside a multibyte character.
        let valid = std::str::from_utf8(&bytes).map_or_else(|e| e.valid_up_to(), str::len);
        if let Some((meta, chars)) = svg::read_meta(&bytes[..valid])
            && let FontSource::Cloud { id } = meta.source
            && chars > 0
        {
            return Some((FontKey::cloud(id), meta, chars));
        }
        file.read_to_end(&mut bytes).ok()?;
    }
    let (meta, chars) = svg::read_meta(&bytes)?;
    Some((FontKey::of(&meta, &bytes), meta, chars))
}

fn svg_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> =
        rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("svg"))).collect();
    v.sort();
    v
}

/// A file name every OS accepts: no path separators or reserved characters, no trailing dots.
fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').trim().to_string();
    if s.is_empty() { "font".into() } else { s }
}

/// `<dir>/<name>.svg`, or `<name> (<id>).svg` / `<name> 2.svg`… when that file exists.
fn unique_path(dir: &Path, name: &str, id: Option<i64>) -> PathBuf {
    let base = sanitize(name);
    let first = dir.join(format!("{base}.svg"));
    if !first.exists() {
        return first;
    }
    if let Some(id) = id {
        let p = dir.join(format!("{base} ({id}).svg"));
        if !p.exists() {
            return p;
        }
    }
    (2..).map(|k| dir.join(format!("{base} {k}.svg"))).find(|p| !p.exists()).expect("some name is free")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("svg.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Watches library folders; dropping it stops watching.
pub struct LibraryWatcher {
    _watcher: notify::RecommendedWatcher,
}

/// Call `on_change` (on a background thread) after files in `dirs` change, at most once per
/// burst: events are gathered for 300 ms first. Folders that do not exist are skipped.
pub fn watch(dirs: &[PathBuf], on_change: impl Fn() + Send + 'static) -> notify::Result<LibraryWatcher> {
    use notify::Watcher as _;
    let (tx, rx) = mpsc::channel();
    let mut w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
        if ev.is_ok_and(|e| !e.kind.is_access()) {
            let _ = tx.send(());
        }
    })?;
    for d in dirs.iter().filter(|d| d.is_dir()) {
        w.watch(d, notify::RecursiveMode::NonRecursive)?;
    }
    std::thread::spawn(move || {
        // Ends when the watcher (and so the sender) is dropped.
        while rx.recv().is_ok() {
            while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
            on_change();
        }
    });
    Ok(LibraryWatcher { _watcher: w })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::Glyph;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("penkaku-lib-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn font(c: char) -> Font {
        Font { glyphs: [(c, Glyph { advance: 7.0, strokes: vec![vec![(0.0, 0.0), (7.0, 7.0)]] })].into_iter().collect() }
    }

    fn imported(dir: &Path, file: &str, c: char) -> PathBuf {
        let p = dir.join(file);
        std::fs::write(&p, svg::write(&font(c), &FontMeta { name: file.into(), source: FontSource::Imported })).unwrap();
        p
    }

    #[test]
    fn local_ids_map_back_to_keys() {
        for k in [FontKey::cloud(0), FontKey::cloud(42), FontKey("sha:00ab12ff3c4d".into()), FontKey("sha:ffffffffffff".into())] {
            assert_eq!(FontKey::from_local_id(k.local_id()), k);
        }
        assert!(FontKey("sha:00ab12ff3c4d".into()).local_id() < 0);
        assert_eq!(FontKey::from_local_id(i64::MIN).0, "sha:8000000000000000");
    }

    #[test]
    fn scan_save_load_and_dedupe() {
        let (a, b) = (tmp("scan-a"), tmp("scan-b"));
        let lib = FontLibrary::new(a.clone(), vec![b.clone()]);
        let p = lib.save_cloud(7, "雅/体?", &font('你')).unwrap();
        assert_eq!(p.file_name().unwrap(), "雅_体_.svg");
        // Same cloud font in the extra folder, and an unrelated file.
        std::fs::copy(&p, b.join("copy.svg")).unwrap();
        std::fs::write(b.join("notes.svg"), "<svg/>").unwrap();
        imported(&b, "mine.svg", '好');
        let all = lib.scan();
        assert_eq!(all.len(), 2, "{all:?}");
        let cloud = all.iter().find(|e| e.key == FontKey::cloud(7)).unwrap();
        assert_eq!((cloud.chars, cloud.copies.len(), cloud.path.parent()), (1, 1, Some(a.as_path())));
        let (f, m) = lib.load(&FontKey::cloud(7)).unwrap();
        assert_eq!((f, m.name.as_str()), (font('你'), "雅/体?"));
        // Saving again replaces the same file.
        lib.save_cloud(7, "雅/体?", &font('好')).unwrap();
        assert_eq!(svg_files(&a).len(), 1);
        assert!(lib.load(&FontKey::cloud(7)).unwrap().0.get('好').is_some());
        // A previously scanned entry still falls back to the extra folder if its first copy disappears.
        std::fs::remove_file(p).unwrap();
        assert_eq!(cloud.load().unwrap().0, font('你'));
    }

    #[test]
    fn imported_key_and_count_include_glyphs_after_the_header() {
        let dir = tmp("large-svg");
        let path = dir.join("large.svg");
        let mut text = String::from("<svg><font><glyph unicode='A'/>");
        text.push_str(&" ".repeat(65535 - text.len()));
        text.push_str("汉<glyph unicode='B'/></font></svg>");
        std::fs::write(&path, &text).unwrap();
        let (key, meta, chars) = scan_file(&path).unwrap();
        assert_eq!(chars, 2);
        assert_eq!(key, FontKey::of(&meta, text.as_bytes()));
    }

    #[test]
    fn skips_copies_with_no_usable_glyphs() {
        let (a, b) = (tmp("empty-a"), tmp("empty-b"));
        let lib = FontLibrary::new(a, vec![b.clone()]);
        let path = lib.save_cloud(7, "空", &Font::default()).unwrap();
        assert!(lib.load(&FontKey::cloud(7)).is_err());
        let extra = FontLibrary::new(b, vec![]);
        extra.save_cloud(7, "有效", &font('好')).unwrap();
        assert_eq!(lib.load(&FontKey::cloud(7)).unwrap().0, font('好'));
        assert!(path.exists());
    }

    #[test]
    fn import_export_zip_and_remove() {
        let (src, lib_dir, out) = (tmp("imp-src"), tmp("imp-lib"), tmp("imp-out"));
        let lib = FontLibrary::new(lib_dir.clone(), vec![]);
        let one = imported(&src, "one.svg", '一');
        let two = imported(&src, "two.svg", '二');
        let keys = lib.import(&[one.clone(), two, one.clone()]).unwrap();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], keys[2]);
        assert_eq!(svg_files(&lib_dir).len(), 2);
        let keys = &keys[..2];
        // Importing the same file again adds nothing.
        lib.import(&[one]).unwrap();
        assert_eq!(svg_files(&lib_dir).len(), 2);
        let zip = out.join("fonts.zip");
        lib.export(keys, &zip).unwrap();
        let other = FontLibrary::new(tmp("imp-other"), vec![]);
        assert_eq!(other.import(&[zip]).unwrap().len(), 2);
        assert_eq!(other.scan().iter().map(|e| e.key.clone()).collect::<Vec<_>>().len(), 2);
        let single = out.join("one.svg");
        lib.export(&keys[..1], &single).unwrap();
        assert!(svg::read_meta(&std::fs::read(&single).unwrap()).is_some());
        assert!(lib.remove(&keys[0]).unwrap());
        assert_eq!(lib.scan().len(), 1);
        let before = std::fs::read(&single).unwrap();
        assert!(lib.export(&keys[..1], &single).is_err());
        assert!(lib.export(keys, &single).is_err());
        assert_eq!(std::fs::read(&single).unwrap(), before);
    }

    #[test]
    fn moving_the_default_folder_keeps_every_font() {
        let (old, new) = (tmp("move-old"), tmp("move-new"));
        let lib = FontLibrary::new(old.clone(), vec![]);
        lib.save_cloud(1, "甲", &font('甲')).unwrap();
        imported(&old, "乙.svg", '乙');
        let keys: Vec<FontKey> = lib.scan().into_iter().map(|e| e.key).collect();
        let moved = lib.move_default(&new).unwrap();
        assert!(svg_files(&old).is_empty());
        for k in &keys {
            assert!(moved.load(k).is_ok(), "{k}");
        }
    }

    #[test]
    fn migrates_the_old_store_once() {
        let root = tmp("migrate");
        let old = root.join("fonts");
        let store = FontStore::new(old.clone());
        store.save(5, "旧字体", &font('旧')).unwrap();
        store.save(6, "旧字体", &font('新')).unwrap();
        let extra = FontLibrary::new(root.join("extra"), vec![]);
        let shared = extra.save_cloud(6, "共享字体", &font('共')).unwrap();
        let lib = FontLibrary::new(root.join("lib"), vec![extra.default_dir]);
        let existing = lib.save_cloud(5, "已有字体", &font('样')).unwrap();
        assert_eq!(lib.migrate_store(&old).unwrap(), 2);
        assert_eq!(svg_files(&lib.default_dir).len(), 2);
        assert_eq!(svg::read_file(&existing).unwrap().0, font('旧'));
        assert_eq!(svg::read_file(&shared).unwrap().0, font('共'));
        assert_eq!(lib.load(&FontKey::cloud(6)).unwrap().0, font('新'));
        assert!(!old.exists() && root.join("fonts.migrated").exists());
        assert_eq!(lib.load(&FontKey::cloud(5)).unwrap().1.name, "旧字体");
        assert_eq!(lib.migrate_store(&old).unwrap(), 0, "nothing left to migrate");
    }

    #[test]
    fn a_file_dropped_into_a_watched_folder_shows_up_within_2_s() {
        let (a, extra) = (tmp("watch-a"), tmp("watch-b"));
        let lib = FontLibrary::new(a.clone(), vec![extra.clone()]);
        let (tx, rx) = mpsc::channel();
        let _w = watch(&[a, extra.clone()], move || {
            let _ = tx.send(());
        })
        .unwrap();
        let t0 = std::time::Instant::now();
        imported(&extra, "dropped.svg", '新');
        rx.recv_timeout(Duration::from_secs(2)).expect("change reported within 2 s");
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(lib.scan().len(), 1);
    }
}
