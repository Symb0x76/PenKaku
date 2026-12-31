//! Fonts in use: the library folders (watched), the role fonts (主线 / 英文 / 符号 / 数字), 字体混用
//! and 字体优化. Everything writing needs is gathered into `AppState::font_set`.

use std::path::PathBuf;
use std::sync::Arc;

use penkaku_core::font::fix::{self, FontFix};
use penkaku_core::font::fontset::{FontRoles, FontSet, MixEntry};
use penkaku_core::font::library::{self, FontKey, LibraryWatcher};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

use super::PenKakuApp;
use crate::font_lib::LibraryStore;
use crate::state::{ActiveFont, AppState};

/// Which role a font plays (字体库 card menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Main,
    English,
    Symbol,
    Number,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Main, Role::English, Role::Symbol, Role::Number];

    pub fn label(self) -> &'static str {
        match self {
            Role::Main => "主线字体",
            Role::English => "英文字体",
            Role::Symbol => "符号字体",
            Role::Number => "数字字体",
        }
    }

    pub fn slot(self, r: &mut FontRoles) -> &mut Option<FontKey> {
        match self {
            Role::Main => &mut r.main,
            Role::English => &mut r.english,
            Role::Symbol => &mut r.symbol,
            Role::Number => &mut r.number,
        }
    }

    pub fn get(self, r: &FontRoles) -> Option<&FontKey> {
        match self {
            Role::Main => r.main.as_ref(),
            Role::English => r.english.as_ref(),
            Role::Symbol => r.symbol.as_ref(),
            Role::Number => r.number.as_ref(),
        }
    }
}

/// Keeps the library folders watched while the app runs.
pub struct LibraryWatch {
    _watcher: LibraryWatcher,
    _task: Task<()>,
}

impl PenKakuApp {
    /// Load every font the roles and the mix name (applying 字体优化) and rebuild the font set.
    /// Fonts not in the library are skipped.
    pub(crate) fn reload_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let f = st.settings.fonts.clone();
        let store = st.fonts.clone();
        let mut keys = f.roles.keys();
        for m in &f.mix {
            if !keys.contains(&m.key) {
                keys.push(m.key.clone());
            }
        }
        self.font_reload = cx.spawn_in(window, async move |this, cx| {
            let (set, arrows, active) = cx.background_executor().spawn(async move {
                let mut loaded = Vec::new();
                let mut arrows = std::collections::HashMap::new();
                for key in keys {
                    let Ok(font) = store.load(key.local_id()).inspect_err(|e| log::warn!("loading font {key}: {e}")) else { continue };
                    let fixes = f.fix_for(&key);
                    let mut font = if fixes.any() { fix::apply(&font, &fixes) } else { font };
                    font.compose_math();
                    arrows.insert(key.clone(), font.compose_arrows());
                    loaded.push((key, Arc::new(font)));
                }
                // FontRoles::keys puts the main font first, just like FontSet's fallback.
                let active = loaded.first().and_then(|(key, _)| {
                    let id = key.local_id();
                    Some(ActiveFont { id, name: store.name_of(id)? })
                });
                (FontSet::build(&loaded, &f.roles, &f.mix, f.mix_salt), arrows, active)
            }).await;
            let _ = this.update_in(cx, |app, window, cx| {
                let st = cx.global_mut::<AppState>();
                st.composed_arrows = arrows;
                st.font_set = Arc::new(set);
                st.font_set_gen += 1;
                // 字体优化 may have changed: load the characters' own fonts again.
                st.run_fonts.clear();
                st.active_font = active;
                app.sync_font_select(window, cx);
                cx.notify();
            });
        });
    }

    /// Make a library font the main font (字体库 使用, the ribbon picker).
    pub(crate) fn use_main_font(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_role(id, Role::Main, window, cx);
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
    }

    pub(crate) fn set_role(&mut self, id: i64, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        let key = FontKey::from_local_id(id);
        self.edit_settings(cx, |st| {
            *role.slot(&mut st.settings.fonts.roles) = Some(key.clone());
            if role == Role::Main {
                // Older builds read this; retain the original numeric ID.
                st.settings.page.font_id = key.cloud_id();
            }
        });
        self.reload_fonts(window, cx);
    }

    /// Stop using a font for a role (the main role always keeps a font).
    pub(crate) fn clear_role(&mut self, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        if role != Role::Main {
            self.edit_settings(cx, |st| *role.slot(&mut st.settings.fonts.roles) = None);
            self.reload_fonts(window, cx);
        }
    }

    /// 加入混用 / 移出混用.
    pub(crate) fn toggle_mix(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let key = FontKey::from_local_id(id);
        self.edit_settings(cx, |st| {
            let mix = &mut st.settings.fonts.mix;
            match mix.iter().position(|m| m.key == key) {
                Some(i) => {
                    mix.remove(i);
                }
                None => mix.push(MixEntry { key: key.clone(), weight: 1.0 }),
            }
        });
        self.reload_fonts(window, cx);
    }

    pub(crate) fn set_mix_weight(&mut self, id: i64, weight: f32, window: &mut Window, cx: &mut Context<Self>) {
        let key = FontKey::from_local_id(id);
        self.edit_settings(cx, |st| {
            if let Some(m) = st.settings.fonts.mix.iter_mut().find(|m| m.key == key) {
                m.weight = weight.clamp(0.0, 100.0);
            }
        });
        self.reload_fonts(window, cx);
    }

    /// 换一组: deal the mixed fonts out to the characters again.
    pub(crate) fn reroll_mix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| st.settings.fonts.mix_salt = st.settings.fonts.mix_salt.wrapping_add(0x9E37_79B9));
        self.reload_fonts(window, cx);
    }

    pub(crate) fn set_font_fix(&mut self, fix: FontFix, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| st.settings.fonts.fix = fix);
        self.reload_fonts(window, cx);
    }

    /// 字符微调's red links: turn a clean-up on for one font only.
    pub(crate) fn add_font_fix(&mut self, key: FontKey, add: FontFix, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| {
            let e = st.settings.fonts.fix_fonts.entry(key).or_default();
            *e = e.union(add);
        });
        self.reload_fonts(window, cx);
    }

    /// 反转笔顺 on or off for one font (dropping its entry when no fix is left).
    pub(crate) fn toggle_font_reverse(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let key = FontKey::from_local_id(id);
        self.edit_settings(cx, |st| {
            let fixes = &mut st.settings.fonts.fix_fonts;
            let e = fixes.entry(key.clone()).or_default();
            e.reverse_strokes ^= true;
            if !e.any() {
                fixes.remove(&key);
            }
        });
        self.reload_fonts(window, cx);
    }

    /// Watch the library folders; a change rescans them and reloads the fonts in use.
    pub(crate) fn watch_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lib = cx.global::<AppState>().settings.fonts.library();
        let dirs: Vec<PathBuf> = std::iter::once(lib.default_dir).chain(lib.extra_dirs).collect();
        let (tx, rx) = async_channel::unbounded::<()>();
        let watcher = match library::watch(&dirs, move || {
            let _ = tx.try_send(());
        }) {
            Ok(w) => w,
            Err(e) => {
                log::warn!("watching font folders: {e}");
                self.library_watch = None;
                return;
            }
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update_in(cx, |app, window, cx| app.library_changed(window, cx)).is_err() {
                    break;
                }
            }
        });
        self.library_watch = Some(LibraryWatch { _watcher: watcher, _task: task });
    }

    /// Files in a library folder changed (or the folders did).
    fn library_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let library = cx.global::<AppState>().settings.fonts.library();
        self.library_scan = cx.spawn_in(window, async move |this, cx| {
            let store = cx.background_executor().spawn(async move { Arc::new(LibraryStore::new(library)) }).await;
            let _ = this.update_in(cx, |app, window, cx| app.apply_library(store, window, cx));
        });
    }

    /// Publish one consistent snapshot, then fill in missing previews one page at a time.
    pub(super) fn apply_library(&mut self, store: Arc<LibraryStore>, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global_mut::<AppState>();
        store.retain_summaries(&st.fonts, &mut st.font_summaries);
        st.fonts = store.clone();
        let pending: Vec<_> = store.list().iter().enumerate()
            .filter(|(_, f)| !st.font_summaries.contains_key(&f.id))
            .map(|(i, _)| i).collect();
        self.sync_font_select(window, cx);
        self.reload_fonts(window, cx);
        self.font_scan = cx.spawn(async move |this, cx| {
            for page in pending.chunks(crate::fonts::PER_PAGE) {
                let page = page.to_vec();
                let store = store.clone();
                let built = cx.background_executor().spawn(async move {
                    page.into_iter().map(|i| {
                        let font = &store.list()[i];
                        (font.id, font.summary())
                    }).collect::<Vec<_>>()
                }).await;
                if this.update(cx, |_, cx| cx.global_mut::<AppState>().font_summaries.extend(built)).is_err() {
                    break;
                }
            }
        });
    }

    fn library_busy(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let busy = !self.library_write.is_ready();
        if busy {
            window.push_notification(Notification::info("字体文件操作尚未完成，请稍后重试"), cx);
        }
        busy
    }

    pub(super) fn remove_local_font(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_busy(window, cx) { return }
        let store = cx.global::<AppState>().fonts.clone();
        let Some(font) = store.get(id) else { return };
        let shared = font.entry.copies.iter().any(|p| p.parent() != Some(store.library.default_dir.as_path()));
        let key = FontKey::from_local_id(id);
        self.library_write = cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { store.library.remove(&key) }).await;
            let _ = this.update_in(cx, |app, window, cx| {
                match result {
                    Ok(true) if !shared => app.clear_font_references(&FontKey::from_local_id(id), cx),
                    Ok(true) => {} // The shared copy still serves the same roles and mix.
                    Ok(false) => window.push_notification(Notification::warning("默认文件夹中没有此字体"), cx),
                    Err(e) => window.push_notification(Notification::error(format!("删除失败：{e}")), cx),
                }
                app.library_changed(window, cx);
            });
        });
    }

    fn clear_font_references(&mut self, key: &FontKey, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| {
            let f = &mut st.settings.fonts;
            for role in Role::ALL {
                if role != Role::Main && role.get(&f.roles) == Some(key) {
                    *role.slot(&mut f.roles) = None;
                }
            }
            f.mix.retain(|m| &m.key != key);
        });
    }

    /// 导入字体: `.svg` font files or `.zip` archives of them.
    pub(crate) fn import_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_busy(window, cx) { return }
        let lib = cx.global::<AppState>().settings.fonts.library();
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("导入字体（.svg / .zip）".into()) });
        self.library_write = cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let result = cx.background_executor().spawn(async move { lib.import(&paths) }).await;
            let _ = this.update_in(cx, |app, window, cx| {
                match result {
                    Ok(ids) if ids.is_empty() => window.push_notification(Notification::warning("没有找到 SVG 字体"), cx),
                    Ok(ids) => window.push_notification(Notification::success(format!("已导入 {} 个字体", ids.len())), cx),
                    Err(e) => window.push_notification(Notification::error(format!("导入失败：{e}")), cx),
                }
                app.library_changed(window, cx);
            });
        });
    }

    /// 导出: one font as an `.svg` file.
    pub(crate) fn export_font(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_busy(window, cx) { return }
        let st = cx.global::<AppState>();
        let name = st.fonts.name_of(id).unwrap_or_else(|| "字体".into());
        let store = st.fonts.clone();
        let rx = cx.prompt_for_new_path(&crate::file_ops::documents_dir(), Some(&format!("{name}.svg")));
        self.library_write = cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let dest = path.clone();
            let result = cx.background_executor().spawn(async move {
                store.library.export(&[FontKey::from_local_id(id)], &dest)
            }).await;
            let _ = this.update_in(cx, |_app, window, cx| match result {
                Ok(()) => window.push_notification(Notification::success(format!("已导出到 {}", path.display())), cx),
                Err(e) => window.push_notification(Notification::error(format!("导出失败：{e}")), cx),
            });
        });
    }

    /// 在文件夹中显示.
    pub(crate) fn reveal_font(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(font) = cx.global::<AppState>().fonts.get(id) else { return };
        if let Err(e) = reveal(&font.entry.path) {
            window.push_notification(Notification::error(format!("无法打开文件夹：{e}")), cx);
        }
    }

    pub(crate) fn open_font_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = cx.global::<AppState>().fonts.dir();
        if let Err(e) = open_dir(&dir) {
            window.push_notification(Notification::error(format!("无法打开文件夹：{e}")), cx);
        }
    }

    /// 选项 › 字体 › 更改…: move the default folder (fonts move with it).
    pub(crate) fn change_library_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_busy(window, cx) { return }
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("选择字体文件夹".into()) });
        self.library_write = cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |app, window, cx| match cx.global::<AppState>().settings.fonts.library().move_default(&dir) {
                Ok(lib) => {
                    app.edit_settings(cx, |st| st.settings.fonts.library_dir = Some(lib.default_dir.clone()));
                    window.push_notification(Notification::success(format!("字体文件夹已移到 {}", lib.default_dir.display())), cx);
                    app.apply_library_dirs(window, cx);
                }
                Err(e) => window.push_notification(Notification::error(format!("移动失败，字体仍在原文件夹：{e}")), cx),
            });
        });
    }

    /// 选项 › 字体 › 添加…: one more folder to read fonts from.
    pub(crate) fn add_library_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("添加字体文件夹".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let _ = this.update_in(cx, |app, window, cx| {
                app.edit_settings(cx, |st| {
                    for p in paths {
                        if !st.settings.fonts.extra_dirs.contains(&p) {
                            st.settings.fonts.extra_dirs.push(p);
                        }
                    }
                });
                app.apply_library_dirs(window, cx);
            });
        })
        .detach();
    }

    pub(crate) fn remove_library_dir(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| {
            if ix < st.settings.fonts.extra_dirs.len() {
                st.settings.fonts.extra_dirs.remove(ix);
            }
        });
        self.apply_library_dirs(window, cx);
    }

    fn apply_library_dirs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.watch_library(window, cx);
        self.library_changed(window, cx);
    }
}

/// Show `path` selected in the system file manager.
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    if cfg!(target_os = "windows") {
        std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn().map(drop)
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(path).spawn().map(drop)
    } else {
        open_dir(path.parent().unwrap_or(path))
    }
}

pub(crate) fn open_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let cmd = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd).arg(dir).spawn().map(drop)
}
