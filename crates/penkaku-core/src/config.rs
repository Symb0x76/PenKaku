//! Persistent settings (`%APPDATA%\penkaku\config\settings.toml` on Windows) and a one-shot
//! importer for ChiXie3's `config.ini`.
//!
//! Secrets never go here: the account is stored, the password lives in the OS credential store
//! (`credentials.rs`). The importer deliberately ignores ChiXie3's `[LoginConfig]`, which holds the
//! password in plaintext.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::profile::DeviceProfile;
use crate::handwriting::{Span, StyleFile};
use crate::{Error, Result};

/// Verified on the Grbl_ESP32 1.3a board (CH340), 2026-11-06.
pub const DEFAULT_BAUD: u32 = 115_200;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Last login account (phone/email). Password: see `credentials`.
    pub account: Option<String>,
    pub remember_password: bool,
    pub device: DeviceSettings,
    pub page: PageSettings,
    pub style: StyleFile,
    pub ui: UiSettings,
    pub fonts: FontSettings,
    pub templates: TemplateLibrarySettings,
}

/// Template library folders (选项 › 模板).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TemplateLibrarySettings {
    /// The default library folder; `None` = `Documents/penkaku/Templates`.
    pub library_dir: Option<PathBuf>,
    /// Extra folders scanned for templates (read-only: shared drives, USB sticks).
    pub extra_dirs: Vec<PathBuf>,
}

/// Font library folders (选项 › 字体).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontSettings {
    /// The default library folder; `None` = `Documents/penkaku/Fonts`.
    pub library_dir: Option<PathBuf>,
    /// Extra folders scanned for fonts (shared drives, USB sticks).
    pub extra_dirs: Vec<PathBuf>,
    /// 主线 / 英文 / 符号 / 数字字体.
    pub roles: crate::font::fontset::FontRoles,
    /// 字体混用: fonts and weights for Chinese characters; empty = off.
    pub mix: Vec<crate::font::fontset::MixEntry>,
    /// 换一组: changes which character gets which mixed font.
    pub mix_salt: u64,
    /// 字体优化 applied to every font when fonts are loaded.
    pub fix: crate::font::fix::FontFix,
    /// 字符微调's 字符重复轨迹优化 / 异常宽度字符处理 and the font card's 反转笔顺: clean-ups for
    /// one font only, on top of `fix`.
    pub fix_fonts: std::collections::BTreeMap<crate::font::library::FontKey, crate::font::fix::FontFix>,
}

impl FontSettings {
    /// The clean-ups for one font: every font's plus its own.
    pub fn fix_for(&self, key: &crate::font::library::FontKey) -> crate::font::fix::FontFix {
        self.fix.union(self.fix_fonts.get(key).copied().unwrap_or_default())
    }

    pub fn library(&self) -> crate::font::library::FontLibrary {
        let dir = self.library_dir.clone().unwrap_or_else(crate::font::library::default_dir);
        crate::font::library::FontLibrary::new(dir, self.extra_dirs.clone())
    }
}

/// Console input history kept in settings (newest first).
pub const CONSOLE_HISTORY_MAX: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSettings {
    pub profile: DeviceProfile,
    pub baud: u32,
    pub last_port: Option<String>,
    pub last_ip: Option<String>,
    /// Connect by itself when a ChiXie USB board (or `last_port`) appears.
    pub auto_connect: bool,
    /// 自定义命令: named buttons under the console; each line of `lines` is sent in order.
    pub custom_commands: Vec<CustomCommand>,
    /// Console input history, newest first, at most `CONSOLE_HISTORY_MAX` entries.
    pub console_history: Vec<String>,
    /// 落笔校准 options kept across openings / restarts so the picked depth stays highlighted
    /// at its original position; empty = generate a ladder around the current pen-down Z.
    pub calibration_levels: Vec<f32>,
}

/// One 自定义命令 button: `lines` holds G-code / `$` lines, one command per line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomCommand {
    pub name: String,
    pub lines: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageSettings {
    pub font_id: Option<i64>,
    /// ChiXie3 font size; mm per glyph unit = size / 100.
    pub font_size: f32,
    /// Baseline-to-baseline distance, mm (≈10.25 measured in ChiXie3's default template).
    pub line_height: f32,
    /// Extra spacing after every character, mm (0 = the font's own advance). Applied on top of
    /// the random 字距 when 随机排布 is on; grid cells and table cells keep their own pitch.
    pub char_spacing: f32,
    /// Paper size in mm (portrait width × height).
    pub paper: (f32, f32),
    /// Margins in mm: left, top, right, bottom.
    pub margins: (f32, f32, f32, f32),
    /// Active page template (name in `templates.toml`); `None` = blank page.
    pub template: Option<String>,
    /// 避头尾 (参数设置 › 排版).
    pub kinsoku: bool,
    /// 数字/字母两个一格: two Latin letters share a 作文格 cell (digits always do).
    pub grid_pair_letters: bool,
    /// 作文格分词: keep a word on one 作文格 row.
    pub grid_keep_words: bool,
    /// 书写原点: where the pen stands at job start.
    pub origin: crate::profile::Origin,
    /// 页面旋转: pages written turned 180°.
    pub rotation: crate::profile::PageRotation,
    /// 多色绘制: write each pen colour in turn, changing pens in between.
    pub multicolour: bool,
}

/// 界面外观: follow the OS (跟随系统), always light, or always dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// 界面外观: 跟随系统 / 浅色 / 深色.
    pub theme: ThemePreference,
    /// Old light/dark boolean from settings files without `theme`. Read by `Settings::load`
    /// for migration and never written again.
    #[serde(default, skip_serializing)]
    pub dark: bool,
    pub locale: String,
    /// Draw template ruling (rows / grid) in the editor.
    pub show_guides: bool,
    /// 双页: two pages side by side in the editor.
    pub double_page: bool,
    /// 行号 in the left margin (preview only).
    pub line_numbers: bool,
    /// 页码 under each page (preview only).
    pub page_numbers: bool,
    /// 页码水印 in the centre of each page (view only).
    pub page_watermark: bool,
    /// 导出 PDF / 打印: 打印文字 (the handwriting) and 打印背景图 (the template's ruling).
    pub print_text: bool,
    pub print_background: bool,
    /// Last opened/saved document name for the title bar, restored with the autosaved draft.
    pub last_doc_name: Option<String>,
    /// Our own `.docx` to save back into after a restart (`None` for foreign files).
    pub last_doc_path: Option<PathBuf>,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            profile: DeviceProfile::default(),
            baud: DEFAULT_BAUD,
            last_port: None,
            last_ip: None,
            auto_connect: true,
            custom_commands: Vec::new(),
            console_history: Vec::new(),
            calibration_levels: Vec::new(),
        }
    }
}

impl Default for PageSettings {
    fn default() -> Self {
        // A4 with 21 mm side margins matches the ≈168 mm writable width seen in captures.
        Self { font_id: None, font_size: 100.0, line_height: 10.25, char_spacing: 0.0, paper: (210.0, 297.0), margins: (21.0, 20.0, 21.0, 20.0), template: None, kinsoku: true, grid_pair_letters: false, grid_keep_words: false, origin: Default::default(), rotation: Default::default(), multicolour: false }
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self { theme: ThemePreference::System, dark: false, locale: "zh-CN".into(), show_guides: true, double_page: false, line_numbers: false, page_numbers: false, page_watermark: false, print_text: true, print_background: true, last_doc_name: None, last_doc_path: None }
    }
}

impl PageSettings {
    /// Writable area (paper minus margins), mm.
    pub fn writable(&self) -> (f32, f32) {
        let (w, h) = self.paper;
        let (l, t, r, b) = self.margins;
        ((w - l - r).max(1.0), (h - t - b).max(1.0))
    }
}

impl Settings {
    /// Layout parameters for the current page and style. Origin (0,0) is the top-left of the
    /// writable area = the pen's start position, Y negative going down the page, matching what
    /// ChiXie3 streams (docs/protocol.md).
    pub fn page_params(&self) -> crate::layout::PageParams {
        self.page_params_with(crate::layout::Ruling::Free)
    }

    /// Like [`Settings::page_params`], with the active template's ruling (rows / grid / table).
    pub fn page_params_with(&self, ruling: crate::layout::Ruling) -> crate::layout::PageParams {
        let (width, height) = self.page.writable();
        crate::layout::PageParams {
            mm_per_unit: crate::calibration::mm_per_unit_for_font_size(self.page.font_size),
            line_height: self.page.line_height,
            char_spacing: self.page.char_spacing,
            origin: (0.0, 0.0),
            page: Some(crate::layout::PageBox { width, height }),
            style: self.style.handwriting.clone(),
            deformation: self.style.deformation.clone(),
            ruling,
            kinsoku: self.page.kinsoku,
            grid_pair_letters: self.page.grid_pair_letters,
            grid_keep_words: self.page.grid_keep_words,
            ..Default::default()
        }
    }

    /// Default location: `<data dir>/settings.toml` for a portable copy (see [`portable_dir`]),
    /// else `<config dir>/penkaku/.../settings.toml`.
    pub fn default_path() -> Result<PathBuf> {
        if let Some(dir) = std::env::current_exe().ok().and_then(|exe| portable_dir(&exe)) {
            return Ok(dir.join("settings.toml"));
        }
        let dirs = directories::ProjectDirs::from("", "", "penkaku")
            .ok_or_else(|| Error::Config("no home directory".into()))?;
        Ok(dirs.config_dir().join("settings.toml"))
    }

    /// Load settings; a missing file yields defaults. Unknown keys are ignored and missing keys
    /// take defaults, so old files keep working as fields are added.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut s: Self = toml::from_str(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
                // Files from before `ui.theme`: a saved `dark = true` stays dark; the old
                // default `dark = false` becomes 跟随系统.
                let raw: toml::Value = toml::from_str(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
                let has_theme = raw.get("ui").and_then(|u| u.get("theme")).is_some();
                if !has_theme && s.ui.dark {
                    s.ui.theme = ThemePreference::Dark;
                }
                s.ui.dark = false;
                // 落笔深度校准文件: resolve against the settings directory and load the grid.
                if let Some(file) = s.device.profile.depth_calibration_file.clone() {
                    let p = if file.is_absolute() {
                        file
                    } else {
                        path.parent().unwrap_or_else(|| Path::new(".")).join(file)
                    };
                    match crate::depth::DepthCalibration::load(&p) {
                        Ok(cal) if cal.applies_to(s.device.profile.device_type, s.device.profile.axis_map) => {
                            s.device.profile.depth_calibration = Some(Box::new(cal));
                        }
                        Ok(_) => log::warn!("depth calibration {}: device type / axis map mismatch; ignored", p.display()),
                        Err(e) => log::warn!("depth calibration {}: {e}", p.display()),
                    }
                }
                Ok(s)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write atomically (temp file + rename) so a crash never leaves a half-written file.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Import handwriting and deformation settings from ChiXie3's `config.ini`
/// (`%USERPROFILE%\ChiXie3\conf\config.ini`). Only plain keys in `[WriteConfig]` and
/// `[CharacterDeformation]` are read; `[LoginConfig]` and QVariant blobs are ignored.
pub fn import_chixie3(ini_text: &str) -> StyleFile {
    let ini = parse_ini(ini_text);
    let get = |sec: &str, key: &str| ini.get(&(sec.to_string(), key.to_string())).map(String::as_str);
    let num = |sec: &str, key: &str| get(sec, key).and_then(|v| v.parse::<f32>().ok());
    let flag = |sec: &str, key: &str| get(sec, key).map(|v| v.eq_ignore_ascii_case("true"));
    let span = |sec: &str, min: &str, max: &str, default: Span| match (num(sec, min), num(sec, max)) {
        (Some(a), Some(b)) => Span::new(a, b),
        _ => default,
    };

    let mut s = StyleFile::default();
    let (w, h) = ("WriteConfig", &mut s.handwriting);
    // ChiXie3 always applies its jitter in the default writing mode (captures).
    h.enabled = true;
    h.char_spacing_zh = span(w, "min_char_spacing_zh", "max_char_spacing_zh", h.char_spacing_zh);
    h.char_spacing_en = span(w, "min_char_spacing_en", "max_char_spacing_en", h.char_spacing_en);
    h.space_width_zh = span(w, "min_space_width_zh", "max_space_width_zh", h.space_width_zh);
    h.space_width_en = span(w, "min_space_width_en", "max_space_width_en", h.space_width_en);
    h.vertical_offset = span(w, "min_vertical_offset", "max_vertical_offset", h.vertical_offset);
    if let Some(v) = flag(w, "intelligent_vertical_offset") {
        h.intelligent_vertical_offset = v;
    }
    if let Some(v) = flag(w, "random_correct_offset") {
        h.random_correct_offset = v;
    }
    match (flag(w, "first_text_not_align"), num(w, "first_text_not_align_range")) {
        (Some(false), _) => h.line_start_offset = Span::new(0.0, 0.0),
        (_, Some(r)) => h.line_start_offset = Span::new(0.0, r),
        _ => {}
    }
    // min/max_first_line_indent are present in ChiXie3 but were not applied in captures of the
    // default mode, so they are not imported (first_line_indent stays None). VERIFY.

    let (c, d) = ("CharacterDeformation", &mut s.deformation);
    if let Some(v) = flag(c, "EnableCharacterDeformation") {
        d.enabled = v;
    }
    if let Some(v) = flag(c, "enable_base_deform") {
        d.base = v;
    }
    if let Some(v) = flag(c, "enable_shape_deform") {
        d.shape = v;
    }
    d.h_scale_pct = span(c, "min_horizontal_scale", "max_horizontal_scale", d.h_scale_pct);
    d.v_scale_pct = span(c, "min_vertical_scale", "max_vertical_scale", d.v_scale_pct);
    d.rotation_deg = span(c, "min_rotation_angle", "max_rotation_angle", d.rotation_deg);
    if let Some(v) = num(c, "stroke_deform_degree") {
        d.stroke_degree = v;
    }
    if let Some(v) = num(c, "shape_deform_degree") {
        d.shape_degree = v;
    }
    if let Some(v) = flag(c, "randomly_delete_trailing") {
        d.remove_tails = v;
    }
    s
}

/// Minimal INI reader for Qt `QSettings` files: `[Section]` headers and `key=value` lines.
/// Values are trimmed; surrounding double quotes are removed. Sections other than the two the
/// importer needs are skipped entirely (so `[LoginConfig]` values are never even stored).
fn parse_ini(text: &str) -> HashMap<(String, String), String> {
    const WANTED: [&str; 2] = ["WriteConfig", "CharacterDeformation"];
    let mut out = HashMap::new();
    let mut section: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = WANTED.into_iter().find(|w| *w == name);
            continue;
        }
        let (Some(sec), Some((k, v))) = (section, line.split_once('=')) else { continue };
        let v = v.trim();
        let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(v);
        out.insert((sec.to_string(), k.trim().to_string()), v.to_string());
    }
    out
}

/// Marker file that makes a copy portable: with it next to the program, settings, fonts and
/// templates live in a `data` folder beside it instead of the user's config dir.
pub const PORTABLE_MARKER: &str = "portable";

/// The portable data folder for the program at `exe`, if a [`PORTABLE_MARKER`] sits next to it.
/// For a macOS bundle (`X.app/Contents/MacOS/exe`) the marker and `data` sit next to `X.app`,
/// since writing inside the bundle breaks its signature.
pub fn portable_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let bundle = dir
        .ends_with("Contents/MacOS")
        .then(|| dir.parent()?.parent()?.parent())
        .flatten();
    [Some(dir), bundle].into_iter().flatten().find(|d| d.join(PORTABLE_MARKER).is_file()).map(|d| d.join("data"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_marker_moves_data_next_to_the_program() {
        let root = std::env::temp_dir().join(format!("chixie-portable-{}", std::process::id()));
        let app = root.join("penkaku.app/Contents/MacOS");
        std::fs::create_dir_all(&app).unwrap();
        let exe = root.join("penkaku.exe");
        let mac = app.join("penkaku");
        assert_eq!(portable_dir(&exe), None);
        assert_eq!(portable_dir(&mac), None);
        std::fs::write(root.join(PORTABLE_MARKER), "").unwrap();
        assert_eq!(portable_dir(&exe), Some(root.join("data")));
        assert_eq!(portable_dir(&mac), Some(root.join("data")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn script_styles_round_trip_and_old_files_load() {
        let mut s = Settings::default();
        s.style.handwriting.english.scale_pct = 85.0;
        s.style.handwriting.number.baseline_mm = 0.5;
        s.style.handwriting.english.deformation = Some(crate::deformation::Deformation::recommended());
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.style.handwriting, s.style.handwriting);
        // A file from before 中英文分开设置 gets the neutral defaults.
        let old: Settings = toml::from_str("[style.handwriting]\nenabled = true\n").unwrap();
        assert!(!old.style.handwriting.english.moves_glyph() && old.style.handwriting.number.deformation.is_none());
    }

    #[test]
    fn per_font_fixes_add_to_the_global_ones_and_round_trip() {
        use crate::font::fix::FontFix;
        use crate::font::library::FontKey;
        let mut s = Settings::default();
        s.fonts.fix.unify_size = true;
        s.fonts.fix_fonts.insert(FontKey::cloud(7), FontFix { dedupe: true, ..Default::default() });
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.fonts, s.fonts);
        assert_eq!(back.fonts.fix_for(&FontKey::cloud(7)), FontFix { unify_size: true, dedupe: true, ..Default::default() });
        assert_eq!(back.fonts.fix_for(&FontKey::cloud(8)), FontFix { unify_size: true, ..Default::default() });
    }

    /// Shape of a real ChiXie3 config.ini (values from the verified install; login is fake).
    const INI: &str = r#"[LoginConfig]
Account=10000000000
Password=not-a-real-password
RememberPassword=true

[WriteConfig]
min_char_spacing_zh=0.6
max_char_spacing_zh=1.1
min_char_spacing_en=0.5
max_char_spacing_en=1.0
min_space_width_zh=5.0
max_space_width_zh=7.0
min_space_width_en=2.0
max_space_width_en=3.0
min_vertical_offset=0.0
max_vertical_offset=0.3
row_offset_style=1
random_correct_offset=false
min_first_line_indent=15.5
max_first_line_indent=17.0
intelligent_vertical_offset=false
first_text_not_align=true
first_text_not_align_range=2.0

[DeviceConfig]
DeviceParams=@Variant(\0\0\0\b\0\0\0\x1)

[CharacterDeformation]
EnableCharacterDeformation=true
enable_base_deform=true
enable_shape_deform=false
min_horizontal_scale=95
max_horizontal_scale=105
min_vertical_scale=96
max_vertical_scale=104
min_rotation_angle=-3
max_rotation_angle=3
stroke_deform_degree=1
"#;

    #[test]
    fn imports_write_and_deformation_keys() {
        let s = import_chixie3(INI);
        let h = &s.handwriting;
        assert!(h.enabled);
        assert_eq!(h.char_spacing_zh, Span::new(0.6, 1.1));
        assert_eq!(h.space_width_en, Span::new(2.0, 3.0));
        assert_eq!(h.vertical_offset, Span::new(0.0, 0.3));
        assert_eq!(h.line_start_offset, Span::new(0.0, 2.0));
        assert_eq!(h.first_line_indent, None);
        let d = &s.deformation;
        assert!(d.enabled && d.base && !d.shape);
        assert_eq!(d.h_scale_pct, Span::new(95.0, 105.0));
        assert_eq!(d.rotation_deg, Span::new(-3.0, 3.0));
        assert_eq!(d.stroke_degree, 1.0);
    }

    #[test]
    fn login_section_is_never_read() {
        let ini = parse_ini(INI);
        assert!(ini.keys().all(|(sec, _)| sec != "LoginConfig"));
        assert!(!ini.values().any(|v| v.contains("not-a-real-password")));
    }

    #[test]
    fn first_text_not_align_off_disables_line_start_offset() {
        let s = import_chixie3("[WriteConfig]\nfirst_text_not_align=false\nfirst_text_not_align_range=2.0\n");
        assert_eq!(s.handwriting.line_start_offset, Span::new(0.0, 0.0));
    }

    #[test]
    fn settings_roundtrip_and_missing_file() {
        let dir = std::env::temp_dir().join(format!("chixie-cfg-{}", std::process::id()));
        let path = dir.join("settings.toml");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        let mut s = Settings { account: Some("13800000000".into()), remember_password: true, ..Default::default() };
        s.device.last_port = Some("COM4".into());
        s.style = import_chixie3(INI);
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        let text = std::fs::read_to_string(&path).unwrap();
        let has_password_key = text.lines().any(|l| l.trim_start().to_lowercase().starts_with("password"));
        assert!(!has_password_key, "no password field may be persisted:\n{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn device_custom_commands_and_history_roundtrip() {
        let mut s = Settings::default();
        s.device.custom_commands = vec![CustomCommand { name: "归零".into(), lines: "G92 X0 Y0\n$H".into() }];
        s.device.console_history = vec!["$$".into(), "G0 X10".into()];
        let text = toml::to_string(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.device, s.device);
        // Files written before these fields existed still load, with both lists empty.
        let old: Settings = toml::from_str("[device]\nbaud = 115200\n").unwrap();
        assert!(old.device.custom_commands.is_empty() && old.device.console_history.is_empty());
    }

    #[test]
    fn page_params_follow_settings() {
        let mut s = Settings::default();
        s.page.font_size = 50.0;
        s.style.handwriting.enabled = true;
        let p = s.page_params();
        assert_eq!(p.mm_per_unit, 0.5);
        assert_eq!(p.page, Some(crate::layout::PageBox { width: 168.0, height: 257.0 }));
        assert!(p.style.enabled);
        // Landscape = swapped paper.
        s.page.paper = (297.0, 210.0);
        assert_eq!(s.page_params().page.unwrap().width, 255.0);
    }

    #[test]
    fn partial_files_fill_defaults() {
        let s: Settings = toml::from_str("account = \"x\"\n[page]\nfont_size = 80.0\n").unwrap();
        assert_eq!(s.account.as_deref(), Some("x"));
        assert_eq!(s.page.font_size, 80.0);
        assert_eq!(s.page.line_height, 10.25);
    }

    #[test]
    fn legacy_dark_mode_migrates_to_theme_preference() {
        let dir = std::env::temp_dir().join(format!("penkaku-cfg-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        std::fs::write(&path, "[ui]\ndark = true\n").unwrap();
        let dark = Settings::load(&path).unwrap();
        assert_eq!(dark.ui.theme, ThemePreference::Dark);
        assert!(!dark.ui.dark);
        std::fs::write(&path, "[ui]\ndark = false\n").unwrap();
        let system = Settings::load(&path).unwrap();
        assert_eq!(system.ui.theme, ThemePreference::System);
        // New files store only `theme` and round-trip it.
        let mut s = Settings::default();
        s.ui.theme = ThemePreference::Light;
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(!text.lines().any(|l| l.trim_start().starts_with("dark =")), "{text}");
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.ui.theme, ThemePreference::Light);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn depth_calibration_file_loads_with_settings_and_missing_file_is_tolerated() {
        let dir = std::env::temp_dir().join(format!("penkaku-cfg-depth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings_path = dir.join("settings.toml");
        let mut pts = Vec::new();
        for &y in &[-100.0f32, -50.0, 0.0] {
            for &x in &[0.0f32, 50.0, 100.0] {
                pts.push((x, y, if x == 0.0 && y == 0.0 { 0.2 } else { 0.0 }));
            }
        }
        let (cal, _) = crate::depth::DepthCalibration::from_probe("测试机", crate::profile::AxisMap::default(), &pts).unwrap();
        let file = crate::depth::DEPTH_CALIBRATION_FILE;
        cal.save(&dir.join(file)).unwrap();
        let mut s = Settings::default();
        s.device.profile.depth_calibration_file = Some(file.into());
        s.save(&settings_path).unwrap();
        let loaded = Settings::load(&settings_path).unwrap();
        assert!(loaded.device.profile.depth_calibration.is_some());
        // The runtime grid is not duplicated into settings.toml.
        let raw = std::fs::read_to_string(&settings_path).unwrap();
        assert!(!raw.contains("depths"), "{raw}");
        // Deleting the file leaves the path but disables calibration without failing to load.
        std::fs::remove_file(dir.join(file)).unwrap();
        let missing = Settings::load(&settings_path).unwrap();
        assert!(missing.device.profile.depth_calibration_file.is_some());
        assert!(missing.device.profile.depth_calibration.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn char_spacing_and_pen_down_calibration_persist() {
        let mut s = Settings::default();
        s.page.char_spacing = 1.5;
        s.device.profile.pen_down_z = 2.4;
        s.device.calibration_levels = vec![1.4, 1.6, 1.8, 2.0, 2.2, 2.4, 2.6, 2.8, 3.0, 3.2, 3.4];
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.page.char_spacing, 1.5);
        assert_eq!(back.page_params().char_spacing, 1.5);
        assert_eq!(back.device.profile.pen_down_z, 2.4);
        assert_eq!(back.device.calibration_levels, s.device.calibration_levels);
    }
}
