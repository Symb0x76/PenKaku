//! Document lifecycle, draft autosave and G-code export. File formats live in `file_ops`.

use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use penkaku_doc::EditDoc;

use super::{PenKakuApp, fonts_ctl};
use crate::file_ops;
use crate::state::AppState;

const DRAFT_EVERY: Duration = Duration::from_secs(2);

impl PenKakuApp {
    pub(super) fn autosave(cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DRAFT_EVERY).await;
                let Ok(()) = this.update(cx, |app, cx| app.save_draft(cx)) else { break };
            }
        })
    }

    /// Persist the title-bar name and save-in-place file across draft restarts.
    fn remember_doc_assoc(&self, cx: &mut Context<Self>) {
        let (name, file) = (self.doc_name.clone(), self.file.clone());
        let st = cx.global_mut::<AppState>();
        if st.settings.ui.last_doc_name != name || st.settings.ui.last_doc_path != file {
            st.settings.ui.last_doc_name = name;
            st.settings.ui.last_doc_path = file;
            st.save_settings();
        }
    }

    fn save_draft(&mut self, cx: &mut Context<Self>) {
        if !self.doc.update(cx, |d, _| d.take_dirty()) {
            return;
        }
        let st = cx.global::<AppState>();
        let path = file_ops::draft_path(&st.settings_path);
        if let Err(e) = file_ops::save(&path, self.doc.read(cx).doc(), st.settings.style.handwriting.seed, &file_ops::table_shapes(st.active_template().as_ref())) {
            log::warn!("draft {}: {e}", path.display());
        }
    }

    pub(super) fn new_doc(&mut self, template: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.file = None;
        self.doc_name = None;
        self.remember_doc_assoc(cx);
        self.apply_template(template, cx);
        self.doc.update(cx, |d, cx| d.replace_doc(EditDoc::from_text(""), cx));
        self.save_draft(cx);
        self.close_backstage(window, cx);
    }

    pub(super) fn open_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("打开".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |app, window, cx| match file_ops::open(&path) {
                Ok(l) => {
                    if let Some(seed) = l.seed {
                        app.edit_settings(cx, |st| st.settings.style.handwriting.seed = seed);
                    }
                    // Our own documents save back in place; a `.chx` becomes a `.docx` beside it.
                    // Foreign files (Word, text) go through 另存为 so they are never overwritten.
                    let ours = l.seed.is_some();
                    app.file = ours.then(|| path.with_extension("docx"));
                    app.doc_name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                    app.remember_doc_assoc(cx);
                    if ours && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("chx")) {
                        let to = path.with_extension("docx");
                        window.push_notification(Notification::info(format!("旧格式 .chx 已打开，保存时将写入 {}", to.display())), cx);
                    }
                    // On a table form, Word tables are the form's cells, not inline tables.
                    let form = matches!(cx.global::<AppState>().active_template().map(|t| t.ruling()), Some(penkaku_core::layout::Ruling::Table { .. }));
                    let doc = if form && let Some(flat) = l.doc.document().flatten_tables() {
                        EditDoc::from_document(flat)
                    } else {
                        l.doc
                    };
                    if let Some(size) = crate::doc_view::uniform_explicit_size(&doc)
                        && (cx.global::<AppState>().settings.page.font_size - size).abs() > 1e-3
                    {
                        app.edit_settings(cx, |st| st.settings.page.font_size = size);
                    }
                    if let Some(name) = crate::doc_view::uniform_explicit_font(&doc)
                        && let Some(id) = cx.global::<AppState>().fonts.id_of(&name)
                    {
                        app.set_role(id, fonts_ctl::Role::Main, window, cx);
                    }
                    app.doc.update(cx, |d, cx| d.replace_doc(doc, cx));
                    app.save_draft(cx);
                    app.close_backstage(window, cx);
                    crate::picture_ui::offer_sheet(app.doc.clone(), Some(path.clone()), window, cx);
                }
                Err(e) => window.push_notification(Notification::error(format!("打开失败：{e}")), cx),
            });
        })
        .detach();
    }

    pub(super) fn save_doc(&mut self, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let seed = st.settings.style.handwriting.seed;
        let tables = file_ops::table_shapes(st.active_template().as_ref());
        if !save_as && let Some(path) = &self.file {
            let msg = match file_ops::save(path, self.doc.read(cx).doc(), seed, &tables) {
                Ok(()) => {
                    self.doc_name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                    Notification::success(format!("已保存 {}", path.display()))
                }
                Err(e) => Notification::error(format!("保存失败：{e}")),
            };
            window.push_notification(msg, cx);
            self.remember_doc_assoc(cx);
            self.close_backstage(window, cx);
            return;
        }
        // Keep the document as it was when the Save As dialog opened.
        let doc = self.doc.read(cx).doc().clone();
        let suggested = self.doc_name.as_deref().filter(|s| !s.trim().is_empty()).map_or_else(|| "文档.docx".to_string(), |n| format!("{n}.docx"));
        let rx = cx.prompt_for_new_path(&file_ops::documents_dir(), Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else { return };
            if path.extension().is_none() {
                path.set_extension("docx");
            }
            let res = file_ops::save(&path, &doc, seed, &tables);
            let _ = this.update_in(cx, |app, window, cx| {
                let msg = match res {
                    Ok(()) => {
                        app.doc_name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                        app.file = Some(path.clone());
                        Notification::success(format!("已保存 {}", path.display()))
                    }
                    Err(e) => Notification::error(format!("保存失败：{e}")),
                };
                window.push_notification(msg, cx);
                app.remember_doc_assoc(cx);
                app.close_backstage(window, cx);
            });
        })
        .detach();
    }

    pub(super) fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx).document();
        if doc.stroke_count() == 0 {
            window.push_notification(Notification::warning("没有可导出的笔画（请先选择字体并输入文字）"), cx);
            return;
        }
        let profile = cx.global::<AppState>().settings.device.profile.clone();
        let pages = self.written_pages(cx);
        let suggested = self.doc_name.as_deref().filter(|s| !s.trim().is_empty()).map_or_else(|| "chixie.gcode".to_string(), |n| format!("{n}.gcode"));
        let rx = cx.prompt_for_new_path(&file_ops::documents_dir(), Some(&suggested));
        cx.spawn_in(window, async move |_this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let msg = match file_ops::export_files(&pages, &profile, &path) {
                Ok(files) => Notification::success(format!("已导出 {} 个文件：{}", files.len(), files[0].display())),
                Err(e) => Notification::error(format!("导出失败：{e}")),
            };
            let _ = cx.update(|window, cx| window.push_notification(msg, cx));
        })
        .detach();
    }
}
