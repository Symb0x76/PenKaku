//! 字符格式 on the editor: toggles (下划线 / 删除线 / 上标 / 下标 / 标题), 倾斜, the selection's
//! font and size, 清除格式 and 格式刷. Each change is one undo step on the selected chars.

use penkaku_doc::EditDoc;
use penkaku_doc::model::{Attrs, PT_PER_SIZE, Script};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

use super::{DocView, KEY_CONTEXT};
use crate::state::AppState;

actions!(chixie_editor, [ToggleUnderline, ToggleStrike, ToggleSuper, ToggleSub, ToggleTitle, TiltRight, TiltLeft, ClearFormat, CancelPainter]);

/// Changes that need the app window (font loading / settings).
#[derive(Clone, Debug)]
pub enum DocViewEvent {
    /// A font chosen for selected text should become the default (main) font.
    DefaultFont(i64),
}

impl EventEmitter<DocViewEvent> for DocView {}

/// Word's shortcuts (Ctrl+B is 标题 here: there is no bold pen).
pub fn bind_keys(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    let mac = cfg!(target_os = "macos");
    let k = |win: &'static str, mac_key: &'static str| if mac { mac_key } else { win };
    cx.bind_keys([
        KeyBinding::new(k("ctrl-u", "cmd-u"), ToggleUnderline, c),
        KeyBinding::new(k("ctrl-i", "cmd-i"), TiltRight, c),
        KeyBinding::new(k("ctrl-b", "cmd-b"), ToggleTitle, c),
        KeyBinding::new(k("ctrl-shift-=", "cmd-shift-="), ToggleSuper, c),
        KeyBinding::new(k("ctrl-+", "cmd-+"), ToggleSuper, c),
        KeyBinding::new(k("ctrl-=", "cmd-="), ToggleSub, c),
        KeyBinding::new("escape", CancelPainter, c),
    ]);
}

/// The one explicit size (ChiXie3 units) shared by every character, if the document has text and
/// all of it carries the same `size_pt` — e.g. a draft imported by an older build or saved after
/// selecting all and setting 字号. Opening it adopts that size as the document default.
pub(crate) fn uniform_explicit_size(doc: &EditDoc) -> Option<f32> {
    let n = doc.len();
    if n == 0 {
        return None;
    }
    let d = doc.document();
    let first = d.attrs(0).size_pt?;
    if !(1..n).all(|i| d.attrs(i).size_pt.is_some_and(|s| (s - first).abs() < 1e-4)) {
        return None;
    }
    let size = first / PT_PER_SIZE;
    (size.is_finite() && size > 0.0).then_some(size)
}

/// The one explicit font shared by every visible character, if the document has text and all of it
/// carries the same `font` name — used when opening a document/draft so its default font follows.
pub(crate) fn uniform_explicit_font(doc: &EditDoc) -> Option<String> {
    let d = doc.document();
    let mut out: Option<String> = None;
    let mut any = false;
    for (i, &ch) in doc.chars().iter().enumerate() {
        if matches!(ch, '\n' | penkaku_core::layout::OBJECT | penkaku_core::layout::TABLE_END | penkaku_core::layout::CELL_BREAK) {
            continue;
        }
        any = true;
        let name = d.attrs(i).font.as_deref()?;
        match &out {
            None => out = Some(name.to_string()),
            Some(prev) if prev == name => {}
            _ => return None,
        }
    }
    any.then_some(out).flatten()
}

/// The selection's formats as the ribbon shows them. `font` / `size`: `None` when the selected
/// chars differ (shown blank); `Some(None)` font = the document's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormatState {
    pub selected: bool,
    pub font: Option<Option<String>>,
    /// ChiXie3 size units.
    pub size: Option<f32>,
    pub underline: bool,
    pub strike: bool,
    pub sup: bool,
    pub sub: bool,
    pub title: bool,
    pub tilt_right: bool,
    pub tilt_left: bool,
    pub painter: bool,
    /// Pen colour shared by the selection (`Some(None)` = default black, `None` = mixed).
    pub colour: Option<Option<[u8; 3]>>,
}

impl DocView {
    pub(super) fn format_actions(el: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        el.on_action(cx.listener(|t, _: &ToggleUnderline, w, cx| t.toggle_format(|a| a.underline, |a, on| a.underline = on, w, cx)))
            .on_action(cx.listener(|t, _: &ToggleStrike, w, cx| t.toggle_format(|a| a.strike, |a, on| a.strike = on, w, cx)))
            .on_action(cx.listener(|t, _: &ToggleSuper, w, cx| {
                t.toggle_format(|a| a.script == Script::Super, |a, on| a.script = if on { Script::Super } else { Script::None }, w, cx)
            }))
            .on_action(cx.listener(|t, _: &ToggleSub, w, cx| {
                t.toggle_format(|a| a.script == Script::Sub, |a, on| a.script = if on { Script::Sub } else { Script::None }, w, cx)
            }))
            .on_action(cx.listener(|t, _: &ToggleTitle, w, cx| t.toggle_format(|a| a.title, |a, on| a.title = on, w, cx)))
            .on_action(cx.listener(|t, _: &TiltRight, w, cx| t.toggle_format(|a| a.tilt > 0, |a, on| a.tilt = i8::from(on), w, cx)))
            .on_action(cx.listener(|t, _: &TiltLeft, w, cx| t.toggle_format(|a| a.tilt < 0, |a, on| a.tilt = -i8::from(on), w, cx)))
            .on_action(cx.listener(|t, _: &ClearFormat, w, cx| {
                if t.need_selection(w, cx) {
                    t.doc.clear_format();
                    t.edited(cx);
                }
            }))
            .on_action(cx.listener(|t, _: &CancelPainter, _w, cx| {
                if t.painter.take().is_some() {
                    cx.notify();
                }
            }))
    }

    fn need_selection(&self, window: &mut Window, cx: &mut App) -> bool {
        let ok = !self.doc.selection().is_empty();
        if !ok {
            window.push_notification(Notification::warning("请先选中文字"), cx);
        }
        ok
    }

    fn toggle_format(&mut self, has: fn(&Attrs) -> bool, set: fn(&mut Attrs, bool), window: &mut Window, cx: &mut Context<Self>) {
        if self.need_selection(window, cx) {
            self.doc.toggle_attr(has, set);
            self.edited(cx);
        }
    }

    /// The selection's formats for the ribbon.
    pub fn format_state(&self, cx: &App) -> FormatState {
        let d = &self.doc;
        let on = |f: fn(&Attrs) -> bool| d.common(f) == Some(true);
        let base = cx.global::<AppState>().settings.page.font_size;
        FormatState {
            selected: !d.selection().is_empty(),
            font: d.common(|a| a.font.clone()),
            size: d.common(|a| a.size_pt).map(|s| s.map_or(base, |pt| pt / PT_PER_SIZE)),
            underline: on(|a| a.underline),
            strike: on(|a| a.strike),
            sup: on(|a| a.script == Script::Super),
            sub: on(|a| a.script == Script::Sub),
            title: on(|a| a.title),
            tilt_right: on(|a| a.tilt > 0),
            tilt_left: on(|a| a.tilt < 0),
            painter: self.painter.is_some(),
            colour: d.common(|a| a.colour),
        }
    }

    /// 字体 of the selection (`None` = the document's). Choosing a local font also makes it the
    /// document's default font; unselected chars inheriting the old default are pinned to it in
    /// the same undo step.
    pub fn set_run_font(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self.doc.selection().is_empty() {
            return;
        }
        let same = self.doc.common(|a| a.font.clone()).as_ref() == Some(&name);
        let Some(name) = name else {
            if same {
                return;
            }
            self.doc.set_attrs(|a| a.font = None);
            self.edited(cx);
            return;
        };
        let st = cx.global::<AppState>();
        let font_id = st.fonts.id_of(&name);
        let old_main = st.active_font.as_ref().map(|a| a.name.clone()).or_else(|| {
            st.settings.fonts.roles.main.as_ref().and_then(|k| st.fonts.name_of(k.local_id()))
        });
        let adopt = font_id.is_some() && old_main.as_deref() != Some(name.as_str());
        if adopt {
            self.doc.set_attrs_keeping_font(old_main.as_deref(), |a| a.font = Some(name.clone()));
            self.edited(cx);
            if let Some(id) = font_id {
                cx.emit(DocViewEvent::DefaultFont(id));
            }
            return;
        }
        if same {
            return;
        }
        self.doc.set_attrs(|a| a.font = Some(name.clone()));
        self.edited(cx);
    }

    /// 字符轻重 of the selection: −2 更轻Ⅱ … +2 更重Ⅱ.
    pub fn set_run_weight(&mut self, w: i8, cx: &mut Context<Self>) {
        if self.doc.common(|a| a.weight) == Some(w) {
            return;
        }
        self.doc.set_attrs(|a| a.weight = w);
        self.edited(cx);
    }

    /// The document's default 字号 follows the last edited explicit 字号.
    fn sync_default_size(&self, size: f32, cx: &mut Context<Self>) {
        if !size.is_finite() || size <= 0.0 {
            return;
        }
        let st = cx.global_mut::<AppState>();
        if (st.settings.page.font_size - size).abs() > 1e-3 {
            st.settings.page.font_size = size;
            st.save_settings();
        }
    }

    /// Apply a size change to the selection and make its resulting uniform size the new
    /// default. When the selection sizes differ after the edit, the default is left alone.
    fn edit_run_size(&mut self, old_default_pt: f32, uniform_new_pt: Option<f32>, f: impl Fn(&mut Attrs), cx: &mut Context<Self>) {
        if self.doc.selection().is_empty() {
            return;
        }
        if let Some(pt) = uniform_new_pt {
            self.doc.set_attrs_keeping_default(old_default_pt, f);
            self.sync_default_size(pt / PT_PER_SIZE, cx);
        } else {
            self.doc.set_attrs(f);
        }
        self.edited(cx);
    }

    /// 字号 of the selection, ChiXie3 units (100 = 20 pt).
    pub fn set_run_size(&mut self, size: f32, cx: &mut Context<Self>) {
        if self.doc.selection().is_empty() {
            return;
        }
        let old_size = self.format_state(cx).size;
        let old_default = cx.global::<AppState>().settings.page.font_size;
        if old_size == Some(size) && (old_default - size).abs() <= 1e-3 {
            return;
        }
        let old_default_pt = old_default * PT_PER_SIZE;
        let pt = (size * PT_PER_SIZE).clamp(1.0, 200.0);
        self.doc.set_attrs_keeping_default(old_default_pt, |a| a.size_pt = Some(pt));
        self.sync_default_size(pt / PT_PER_SIZE, cx);
        self.edited(cx);
    }

    /// The new explicit size shared by every selected char after `f`, if it is uniform.
    fn uniform_size_after(&self, old_default_pt: f32, f: impl Fn(f32) -> f32) -> Option<f32> {
        let mut out: Option<f32> = None;
        for i in self.doc.selection() {
            let old = self.doc.document().attrs(i).size_pt.unwrap_or(old_default_pt);
            let new = f(old).clamp(1.0, 200.0);
            match out {
                None => out = Some(new),
                Some(v) if (v - new).abs() > 1e-4 => return None,
                _ => {}
            }
        }
        out
    }

    /// A+ / A− on the selection: each char's size moves by `delta` units (ChiXie3 steps by 10).
    pub fn bump_run_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let old_default = cx.global::<AppState>().settings.page.font_size;
        let old_default_pt = old_default * PT_PER_SIZE;
        let new_pt = self.uniform_size_after(old_default_pt, |pt| pt + delta * PT_PER_SIZE);
        self.edit_run_size(old_default_pt, new_pt, |a| {
            a.size_pt = Some((a.size_pt.unwrap_or(old_default_pt) + delta * PT_PER_SIZE).clamp(1.0, 200.0));
        }, cx);
    }

    /// 字符微调 A+ / A− (ChiXie3: 增大字号5%): each selected char's size times `factor`.
    pub fn scale_run_size(&mut self, factor: f32, cx: &mut Context<Self>) {
        let old_default = cx.global::<AppState>().settings.page.font_size;
        let old_default_pt = old_default * PT_PER_SIZE;
        let new_pt = self.uniform_size_after(old_default_pt, |pt| pt * factor);
        self.edit_run_size(old_default_pt, new_pt, |a| {
            a.size_pt = Some((a.size_pt.unwrap_or(old_default_pt) * factor).clamp(1.0, 200.0));
        }, cx);
    }

    /// The library key of the font that draws the first selected char: its own 字体, else the
    /// font the font set picks for it.
    pub fn selected_font_key(&self, cx: &App) -> Option<penkaku_core::font::library::FontKey> {
        let i = self.doc.selection().start;
        let c = *self.doc.chars().get(i)?;
        let st = cx.global::<AppState>();
        match &self.doc.document().attrs(i).font {
            Some(name) => st.fonts.id_of(name).map(penkaku_core::font::library::FontKey::from_local_id),
            None => st.font_set.key_of(c, self.doc.ids()[i]).cloned(),
        }
    }

    /// The strokes the first selected char is drawn with (page mm, as laid out).
    pub fn selected_strokes(&self) -> Vec<penkaku_core::layout::Stroke> {
        let i = self.doc.selection().start;
        let Some(b) = self.layout.boxes.get(i) else { return Vec::new() };
        let Some(p) = self.layout.pages.get(b.page) else { return Vec::new() };
        p.strokes.iter().zip(&p.stroke_chars).filter(|(_, c)| **c == i).map(|(s, _)| s.clone()).collect()
    }

    /// 格式刷: take the formats at the selection start (or the caret); the next selection made
    /// with the mouse receives them. `sticky` (double-click) keeps it armed until Esc.
    pub fn arm_painter(&mut self, sticky: bool, cx: &mut Context<Self>) {
        let sel = self.doc.selection();
        let d = self.doc.document();
        let src = if sel.is_empty() { d.attrs_at(sel.start) } else { d.attrs(sel.start).clone() };
        self.painter = Some((src, sticky));
        cx.notify();
    }

    /// After a mouse selection: paint it when the 格式刷 is armed.
    pub(super) fn apply_painter(&mut self, cx: &mut Context<Self>) {
        let Some((src, sticky)) = self.painter.clone() else { return };
        if self.doc.selection().is_empty() {
            return;
        }
        self.doc.paint_format(&src);
        if !sticky {
            self.painter = None;
        }
        self.edited(cx);
    }
}
