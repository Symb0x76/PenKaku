//! Ribbon formatting controls, selection synchronization and handwriting settings.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::SelectEvent;
use gpui_kit::component::{IndexPath, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::*;
use penkaku_core::config::import_chixie3;

use super::PenKakuApp;
use crate::font_preview::FontItem;
use crate::fonts::FontsEvent;
use crate::state::AppState;

// The library shortcut occupies the first row of the picker.
fn picker_index(st: &AppState, id: Option<i64>) -> Option<IndexPath> {
    st.fonts.index_of(id?).map(|i| IndexPath::new(i + 1))
}

impl PenKakuApp {
    pub(super) fn formatting_subscriptions(&self, window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 5] {
        [
            cx.subscribe_in(&self.font_size, window, |this, s, ev: &InputEvent, _w, cx| {
                if let (InputEvent::Change, Some(v)) = (ev, parse_in(s, cx, 5.0, 1000.0)) {
                    if this.doc.read(cx).doc().selection().is_empty() {
                        this.edit_settings(cx, |st| st.settings.page.font_size = v);
                    } else {
                        this.doc.update(cx, |d, cx| d.set_run_size(v, cx));
                    }
                }
            }),
            cx.subscribe_in(&self.line_height, window, |this, s, ev: &InputEvent, _w, cx| {
                if let (InputEvent::Change, Some(v)) = (ev, parse_in(s, cx, 1.0, 200.0)) {
                    this.edit_settings(cx, |st| st.settings.page.line_height = v);
                }
            }),
            cx.subscribe_in(&self.char_spacing, window, |this, s, ev: &InputEvent, _w, cx| {
                if let (InputEvent::Change, Some(v)) = (ev, parse_in(s, cx, 0.0, 20.0)) {
                    this.edit_settings(cx, |st| st.settings.page.char_spacing = v);
                }
            }),
            cx.subscribe_in(&self.font_select, window, |this, _s, ev: &SelectEvent<Vec<FontItem>>, window, cx| {
                match ev {
                    // 字体库… is an action, not a font: put the real selection back once the
                    // Select has committed its own (it does so after emitting Confirm).
                    SelectEvent::Confirm(Some(crate::font_preview::FONT_LIBRARY)) => {
                        cx.defer_in(window, |this, window, cx| {
                            this.format_shown = None;
                            this.sync_format_boxes(window, cx);
                        });
                        this.open_fonts(window, cx);
                    }
                    SelectEvent::Confirm(Some(id)) => this.choose_font(*id, window, cx),
                    _ => {}
                }
            }),
            cx.subscribe_in(&self.fonts, window, |this, _v, ev: &FontsEvent, window, cx| match ev {
                FontsEvent::UseLocal(id) => this.use_main_font(*id, window, cx),
                FontsEvent::RemoveLocal(id) => this.remove_local_font(*id, window, cx),
                FontsEvent::SetRole(id, role) => this.set_role(*id, *role, window, cx),
                FontsEvent::ClearRole(role) => this.clear_role(*role, window, cx),
                FontsEvent::ToggleMix(id) => this.toggle_mix(*id, window, cx),
                FontsEvent::ToggleReverse(id) => this.toggle_font_reverse(*id, window, cx),
                FontsEvent::MixWeight(id, w) => this.set_mix_weight(*id, *w, window, cx),
                FontsEvent::RerollMix => this.reroll_mix(window, cx),
                FontsEvent::Reveal(id) => this.reveal_font(*id, window, cx),
                FontsEvent::Export(id) => this.export_font(*id, window, cx),
                FontsEvent::Import => this.import_fonts(window, cx),
                FontsEvent::OpenFolder => this.open_font_folder(window, cx),
                FontsEvent::Compare(fonts, want) => {
                    let sample = crate::font_compare::first_line(this.doc.read(cx).doc_chars());
                    crate::font_compare::open(fonts.clone(), want.clone(), sample, window, cx);
                }
            }),
        ]
    }

    /// The font select and size box show the selection's font and size (blank when mixed), or
    /// the document's without a selection. Only touched when that changes.
    pub(super) fn sync_format_boxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fs = self.doc.read(cx).format_state(cx);
        let key = (fs.selected, fs.font.clone(), fs.size);
        if self.format_shown.as_ref() == Some(&key) {
            return;
        }
        self.format_shown = Some(key);
        let st = cx.global::<AppState>();
        let main = st.active_font.as_ref().map(|f| f.id);
        let (font, size) = if fs.selected {
            let font = match &fs.font {
                Some(Some(name)) => st.fonts.id_of(name),
                Some(None) => main,
                None => None,
            };
            (font, fs.size.map(fmt_num).unwrap_or_default())
        } else {
            (main, fmt_num(st.settings.page.font_size))
        };
        let selected = picker_index(st, font);
        self.font_select.update(cx, |s, cx| s.set_selected_index(selected, window, cx));
        if self.font_size.read(cx).value().as_ref() != size {
            self.font_size.update(cx, |s, cx| s.set_value(size, window, cx));
        }
    }

    /// The library shortcut followed by the fonts available on disk.
    pub(super) fn sync_font_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let items: Vec<FontItem> = std::iter::once(FontItem::library())
            .chain(st.fonts.list().iter().map(|f| FontItem { id: f.id, name: f.name.clone().into() }))
            .collect();
        let active = st.active_font.as_ref().map(|f| f.id);
        let selected = picker_index(st, active);
        self.font_select.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            s.set_selected_index(selected, window, cx);
        });
    }

    fn choose_font(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.doc.read(cx).doc().selection().is_empty() {
            // The selection's own font: a local one; the main font = the document's.
            let st = cx.global::<AppState>();
            let main = st.active_font.as_ref().map(|f| f.id) == Some(id);
            match st.fonts.name_of(id) {
                _ if main => self.doc.update(cx, |d, cx| d.set_run_font(None, cx)),
                Some(name) => self.doc.update(cx, |d, cx| d.set_run_font(Some(name), cx)),
                None => window.push_notification(Notification::info("找不到字体，请检查字体文件夹"), cx),
            }
            return;
        }
        if cx.global::<AppState>().active_font.as_ref().map(|f| f.id) != Some(id) {
            self.use_main_font(id, window, cx);
        }
    }

    pub(super) fn import_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择炽写 config.ini".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let res = std::fs::read(&path).map(|b| import_chixie3(&String::from_utf8_lossy(&b)));
            let _ = this.update_in(cx, |app, window, cx| match res {
                Ok(style) => {
                    app.edit_settings(cx, |st| st.settings.style = style);
                    window.push_notification(Notification::success("已导入炽写的手写效果设置"), cx);
                }
                Err(e) => window.push_notification(Notification::error(format!("导入失败：{e}")), cx),
            });
        })
        .detach();
    }

    pub(crate) fn open_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fonts = self.fonts.clone();
        window.open_dialog(cx, move |dialog, _w, _cx| {
            dialog.title("字体库").w(px(960.)).child(div().h(px(640.)).child(fonts.clone())).on_ok(|_, _, _| false)
        });
    }

    pub(super) fn open_style_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_style_tab(0, window, cx);
    }

    /// 手写效果范围 on tab `tab` (0 中文, 1 英文, 2 数字).
    pub(crate) fn open_style_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.style_dialog.update(cx, |d, cx| d.show_tab(tab, window, cx));
        let content = self.style_dialog.clone();
        // No dimming overlay: the page stays readable behind, so each change can be judged live.
        window.open_dialog(cx, move |dialog, _w, _cx| {
            dialog
                .title("手写效果范围")
                .w(px(460.))
                .overlay(false)
                .child(content.clone())
                .footer(h_flex().justify_end().child(Button::new("style-close").small().label("关闭").on_click(|_: &ClickEvent, w, cx| w.close_dialog(cx))))
                .on_ok(|_, _, _| false)
        });
    }

    pub(super) fn reshuffle(&mut self, cx: &mut Context<Self>) {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        self.edit_settings(cx, |st| st.settings.style.handwriting.seed = seed);
    }
}

pub(crate) fn fmt_num(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn parse_in(s: &Entity<InputState>, cx: &App, min: f32, max: f32) -> Option<f32> {
    s.read(cx).value().trim().parse::<f32>().ok().filter(|v| (min..=max).contains(v))
}
