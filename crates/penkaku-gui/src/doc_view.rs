//! The WYSIWYG page editor: pages stacked on a grey desk (Word "print layout"), handwriting drawn
//! live, caret and selection on the paper, keyboard/mouse/clipboard/undo, and IME through
//! `EntityInputHandler` (all platform ranges are UTF-16; `EditDoc` converts).
//!
//! Geometry: layout coordinates have the writable area's top-left at (0,0) with Y negative going
//! down. On paper that point is (margin_left, margin_top) mm. On screen, page k's top-left is at
//! `origin + (x0, GAP + k * (page_h + GAP))` px and 1 mm = `zoom` px.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use penkaku_core::config::{PageSettings, Settings};
use penkaku_doc::EditDoc;
use penkaku_core::handwriting::StyleFile;
use penkaku_template::Template;
use penkaku_core::font::Font;
use penkaku_core::font::fix;
use penkaku_core::font::fontset::RunFonts;
use penkaku_core::font::library::FontKey;
use penkaku_core::layout::{self, Document};
use penkaku_doc::model::PT_PER_SIZE;
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};

use crate::state::AppState;

/// Gap between pages and around them, px.
const GAP: f32 = 24.0;
/// px per mm that shows paper at roughly its physical size on a 96-dpi screen.
pub const ZOOM_100: f32 = 96.0 / 25.4;
/// Zoom limits (px per mm).
pub const ZOOM_MIN: f32 = ZOOM_100 * 0.1;
pub const ZOOM_MAX: f32 = ZOOM_100 * 5.0;

/// Pages per row, as in Word's print layout: as many as fit across the viewport (so zooming out
/// lays pages side by side), at least two with 双页, never more than there are pages.
fn page_cols(viewport_w: f32, page_w: f32, pages: usize, double: bool) -> usize {
    let fit = ((viewport_w - GAP) / (page_w + GAP)).floor().max(1.0) as usize;
    fit.max(if double { 2 } else { 1 }).min(pages.max(1))
}
pub const KEY_CONTEXT: &str = "PenKakuEditor";

mod format;
mod mini_bar;
pub(crate) use format::{uniform_explicit_font, uniform_explicit_size};
#[allow(unused_imports)]
pub use format::DocViewEvent;
pub(crate) use mini_bar::SIZES;

/// When every visible char carries an explicit size, the page's default 字号 is unused by all
/// glyphs. Normalize layout onto the largest actual style factor so changing the default cannot
/// move existing text, table cells or rules. Returns 1.0 when normalizing does not apply.
fn explicit_layout_norm(doc: &EditDoc, styles: &[Option<layout::CharStyle>]) -> f32 {
    let d = doc.document();
    let mut any_visible = false;
    let mut all_explicit = true;
    let mut max_factor = 0.0f32;
    for (i, &ch) in doc.chars().iter().enumerate() {
        if matches!(ch, '\n' | layout::OBJECT | layout::TABLE_END | layout::CELL_BREAK) {
            continue;
        }
        any_visible = true;
        if d.attrs(i).size_pt.is_none() {
            all_explicit = false;
            break;
        }
        let factor = styles.get(i).copied().flatten().map_or(1.0, |s| s.factor());
        max_factor = max_factor.max(factor);
    }
    if any_visible && all_explicit && max_factor.is_finite() && max_factor > 0.0 && (max_factor - 1.0).abs() > 1e-4 {
        max_factor
    } else {
        1.0
    }
}

/// One 字符微调 step (page menu).
type TuneFn = fn(&mut layout::Tuning);
/// 基线拉平 pulls each char this share of the way back to the line's middle.
const BASELINE_STRENGTH: f32 = 0.5;
pub use format::*;

actions!(
    chixie_editor,
    [
        MoveLeft, MoveRight, MoveUp, MoveDown, SelectLeft, SelectRight, SelectUp, SelectDown,
        WordLeft, WordRight, SelectWordLeft, SelectWordRight, LineStart, LineEnd, SelectLineStart,
        SelectLineEnd, DocStart, DocEnd, Backspace, Delete, BackspaceWord, DeleteWord, Newline,
        SelectAll, Copy, Cut, Paste, Undo, Redo, Save, AlignLeft, AlignCenter, AlignRight,
        AlignJustify, ToggleIndent, HalfSpace, Combine, NextPunctIssue, PrevCell,
    ]
);

/// Key bindings scoped to the editor: Windows/Linux style, with macOS's own text-navigation and
/// ⌘ shortcuts on macOS. Save works app-wide. (gpui-pre 0.3.11 has no `secondary-` key prefix.)
pub fn bind_keys(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([KeyBinding::new(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" }, Save, None)]);
    format::bind_keys(cx);
    // Tab toggles the paragraph indent; Shift+Space types a half space (Ctrl+Space is the IME
    // toggle on Windows).
    // On a table form Tab goes to the next cell and Shift+Tab back.
    cx.bind_keys([KeyBinding::new("tab", ToggleIndent, c), KeyBinding::new("shift-tab", PrevCell, c), KeyBinding::new("shift-space", HalfSpace, c)]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("left", MoveLeft, c),
            KeyBinding::new("right", MoveRight, c),
            KeyBinding::new("up", MoveUp, c),
            KeyBinding::new("down", MoveDown, c),
            KeyBinding::new("shift-left", SelectLeft, c),
            KeyBinding::new("shift-right", SelectRight, c),
            KeyBinding::new("shift-up", SelectUp, c),
            KeyBinding::new("shift-down", SelectDown, c),
            KeyBinding::new("alt-left", WordLeft, c),
            KeyBinding::new("alt-right", WordRight, c),
            KeyBinding::new("alt-shift-left", SelectWordLeft, c),
            KeyBinding::new("alt-shift-right", SelectWordRight, c),
            KeyBinding::new("cmd-left", LineStart, c),
            KeyBinding::new("cmd-right", LineEnd, c),
            KeyBinding::new("cmd-shift-left", SelectLineStart, c),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, c),
            KeyBinding::new("home", LineStart, c),
            KeyBinding::new("end", LineEnd, c),
            KeyBinding::new("cmd-up", DocStart, c),
            KeyBinding::new("cmd-down", DocEnd, c),
            KeyBinding::new("backspace", Backspace, c),
            KeyBinding::new("delete", Delete, c),
            KeyBinding::new("alt-backspace", BackspaceWord, c),
            KeyBinding::new("alt-delete", DeleteWord, c),
            KeyBinding::new("enter", Newline, c),
            KeyBinding::new("cmd-a", SelectAll, c),
            KeyBinding::new("cmd-c", Copy, c),
            KeyBinding::new("cmd-x", Cut, c),
            KeyBinding::new("cmd-v", Paste, c),
            KeyBinding::new("cmd-z", Undo, c),
            KeyBinding::new("cmd-shift-z", Redo, c),
        ]);
        return;
    }
    cx.bind_keys([
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("up", MoveUp, c),
        KeyBinding::new("down", MoveDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("ctrl-backspace", BackspaceWord, c),
        KeyBinding::new("ctrl-delete", DeleteWord, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
    ]);
}

/// Screen geometry of the last paint, for mouse hit-testing and IME candidate placement.
#[derive(Clone, Copy)]
struct Geom {
    origin: Point<Pixels>,
    x0: f32,
    page_w: f32,
    page_h: f32,
    zoom: f32,
    margin_l: f32,
    margin_t: f32,
    /// Pages per row: 1 (单页) or 2 (双页).
    cols: usize,
}

impl Geom {
    fn new(bounds: Bounds<Pixels>, page: &PageSettings, zoom: f32, cols: usize) -> Self {
        let (page_w, page_h) = (page.paper.0 * zoom, page.paper.1 * zoom);
        let row_w = cols as f32 * page_w + (cols - 1) as f32 * GAP;
        let x0 = ((f32::from(bounds.size.width) - row_w) / 2.0).max(GAP);
        Self { origin: bounds.origin, x0, page_w, page_h, zoom, margin_l: page.margins.0, margin_t: page.margins.1, cols }
    }
    fn page_origin(&self, k: usize) -> Point<Pixels> {
        let (row, col) = (k / self.cols, k % self.cols);
        self.origin + point(px(self.x0 + col as f32 * (self.page_w + GAP)), px(GAP + row as f32 * (self.page_h + GAP)))
    }
    /// Layout mm (y up, origin at writable top-left) → screen px on page `k`.
    fn screen(&self, k: usize, x: f32, y: f32) -> Point<Pixels> {
        self.page_origin(k) + point(px((self.margin_l + x) * self.zoom), px((self.margin_t - y) * self.zoom))
    }
    /// Screen px → (page, layout x, layout y).
    fn unproject(&self, p: Point<Pixels>, pages: usize) -> (usize, f32, f32) {
        let rel_y = f32::from(p.y - self.origin.y) - GAP / 2.0;
        let rel_x = f32::from(p.x - self.origin.x) - self.x0 + GAP / 2.0;
        let row = (rel_y / (self.page_h + GAP)).floor().max(0.0) as usize;
        let col = ((rel_x / (self.page_w + GAP)).floor().max(0.0) as usize).min(self.cols - 1);
        let k = (row * self.cols + col).min(pages.saturating_sub(1));
        let o = self.page_origin(k);
        let x = f32::from(p.x - o.x) / self.zoom - self.margin_l;
        let y = self.margin_t - f32::from(p.y - o.y) / self.zoom;
        (k, x, y)
    }
}

pub struct DocView {
    doc: EditDoc,
    layout: Arc<Document>,
    /// Pen colour per char, computed with the layout.
    /// Pen of each char: colour and 字符轻重 (steps).
    ink_of: Arc<Vec<(Option<penkaku_core::profile::Rgb>, f32)>>,
    /// Built page paths, reused across frames (scroll, caret blink) while layout and zoom stay.
    paths: Rc<RefCell<PathCache>>,
    /// Deformed glyphs kept between relayouts (one per font set).
    deform_cache: Arc<layout::DeformCache>,
    has_font: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    zoom: f32,
    geom: Rc<Cell<Option<Geom>>>,
    selecting: bool,
    caret_visible: bool,
    reveal_caret: bool,
    /// 书写原点 marker being dragged: its layout point (mm).
    origin_drag: Option<(f32, f32)>,
    /// Middle-button drag panning: pointer and scroll offset when the button went down.
    middle_pan: Option<(Point<Pixels>, Point<Pixels>)>,
    /// 格式刷 armed: the formats to give the next mouse selection, and whether it stays armed.
    painter: Option<(penkaku_doc::model::Attrs, bool)>,
    /// The floating mini toolbar over the selection is shown (see `mini_bar`).
    mini_open: bool,
    /// Char index currently being written by a running 书写 job (highlighted on the page).
    writing_highlight: Option<usize>,
    /// What the current layout was computed from, to skip needless relayouts.
    /// What the layout was made from: font set generation, page and style settings, template.
    layout_key: Option<(u64, PageSettings, StyleFile, Option<Template>)>,
    dirty_draft: bool,
    _tasks: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl DocView {
    pub fn new(doc: EditDoc, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let sub = cx.observe_global::<AppState>(|this, cx| this.relayout_if_changed(cx));
        let blink = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(530)).await;
                if this.update(cx, |v, cx| {
                    v.caret_visible = !v.caret_visible;
                    cx.notify();
                })
                .is_err()
                {
                    break;
                }
            }
        });
        let mut this = Self {
            doc,
            layout: Arc::new(Document::default()),
            ink_of: Arc::default(),
            paths: Rc::default(),
            deform_cache: Arc::default(),
            has_font: false,
            focus,
            scroll: ScrollHandle::new(),
            zoom: ZOOM_100,
            geom: Rc::new(Cell::new(None)),
            selecting: false,
            caret_visible: true,
            reveal_caret: false,
            origin_drag: None,
            middle_pan: None,
            painter: None,
            mini_open: false,
            writing_highlight: None,
            layout_key: None,
            dirty_draft: false,
            _tasks: vec![blink],
            _subs: vec![sub],
        };
        this.relayout_if_changed(cx);
        this
    }

    // ---- state accessors used by the ribbon / status bar / file ops ----

    pub fn doc(&self) -> &EditDoc {
        &self.doc
    }
    pub fn document(&self) -> Arc<Document> {
        self.layout.clone()
    }
    pub fn zoom(&self) -> f32 {
        self.zoom
    }
    pub fn set_zoom(&mut self, z: f32, cx: &mut Context<Self>) {
        self.zoom = z.clamp(ZOOM_MIN, ZOOM_MAX);
        cx.notify();
    }
    pub fn caret_page(&self) -> usize {
        self.layout.caret(self.doc.caret()).page
    }
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty_draft)
    }
    /// Fit the page width into the viewport (needs one paint).
    pub fn fit_width(&mut self, cx: &mut Context<Self>) {
        let vw = f32::from(self.scroll.bounds().size.width);
        let st = cx.global::<AppState>();
        let cols = if st.settings.ui.double_page { 2.0 } else { 1.0 };
        let paper_w = st.settings.page.paper.0;
        if vw > 100.0 {
            self.set_zoom((vw - (cols + 1.0) * GAP) / (cols * paper_w), cx);
        }
    }

    pub fn replace_doc(&mut self, doc: EditDoc, cx: &mut Context<Self>) {
        self.doc = doc;
        self.writing_highlight = None;
        self.edited(cx);
    }

    /// Highlight the char currently being written by the running device job (`None` clears it).
    pub fn set_writing_highlight(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if self.writing_highlight != i {
            self.writing_highlight = i;
            cx.notify();
        }
    }

    /// Typed / pasted text at the selection (also used by the autotest).
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.doc.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
        self.edited(cx);
    }

    // ---- layout ----

    fn relayout_if_changed(&mut self, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let key = (st.font_set_gen, st.settings.page.clone(), st.settings.style.clone(), st.active_template());
        if self.layout_key.as_ref() != Some(&key) {
            if self.layout_key.as_ref().is_none_or(|k| k.0 != key.0) {
                // New fonts: cached glyphs are keyed by address, start over.
                self.deform_cache = Arc::default();
            }
            self.layout_key = Some(key);
            self.relayout(cx);
        }
    }

    fn relayout(&mut self, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let params = st.settings.page_params_with(st.active_template().map(|t| t.ruling()).unwrap_or_default());
        // Every font in use (roles, mix, fallbacks); empty until one is chosen.
        let fonts = st.font_set.clone();
        self.has_font = !fonts.is_empty();
        self.load_run_fonts(cx);
        self.layout = Arc::new(crate::perf::time(crate::perf::Kind::Relayout, || self.lay_out(&params, cx)));
        let d = self.doc.document();
        let hw = &cx.global::<AppState>().settings.style.handwriting;
        let ids = self.doc.ids();
        self.ink_of = Arc::new((0..self.doc.len()).map(|i| (d.attrs(i).colour, hw.press(d.attrs(i).weight, ids[i]))).collect());
        cx.notify();
    }

    /// Lay the document out with `params`: text, paragraphs, 合并内容, 字符微调, 字符格式 and the
    /// characters' own fonts.
    fn lay_out(&self, params: &layout::PageParams, cx: &App) -> Document {
        let st = cx.global::<AppState>();
        let (joins, tuning) = (self.doc.joins(), self.doc.tunings());
        let styles = self.doc.styles(st.settings.page.font_size * PT_PER_SIZE);
        let by_id = self.doc.char_fonts().into_iter().filter_map(|(id, n)| st.run_fonts.get(n).cloned().flatten().map(|f| (id, f))).collect();
        let fonts = RunFonts { base: &*st.font_set, by_id };
        let blocks = self.doc.blocks();
        // Rebase the layout when every visible char has an explicit size (see the helper).
        let d = self.doc.document();
        let norm = explicit_layout_norm(&self.doc, &styles);
        let params = if (norm - 1.0).abs() > 1e-6 {
            let mut p = params.clone();
            p.mm_per_unit *= norm;
            p
        } else {
            params.clone()
        };
        let adjusted: Vec<Option<layout::CharStyle>>;
        let flow_styles: &[Option<layout::CharStyle>] = if (norm - 1.0).abs() > 1e-6 {
            adjusted = styles
                .iter()
                .map(|st| match st {
                    Some(s) => Some(layout::CharStyle { scale: s.scale / norm, ..*s }),
                    None => Some(layout::CharStyle { scale: 1.0 / norm, ..Default::default() }),
                })
                .collect();
            &adjusted
        } else {
            &styles
        };
        let flow = layout::Flow { chars: self.doc.chars(), ids: self.doc.ids(), paras: d.paras(), joins: &joins, tuning: &tuning, styles: flow_styles, deform_cache: Some(&self.deform_cache), blocks: &blocks };
        layout::layout_flow(&flow, &fonts, &params)
    }

    /// Load the fonts characters name (字体) that are not cached yet; the main font is the
    /// document's own. A name with no local font is remembered as missing.
    fn load_run_fonts(&self, cx: &mut App) {
        let st = cx.global::<AppState>();
        let main = st.active_font.as_ref().map(|a| a.name.as_str());
        let mut names: Vec<String> = self.doc.char_fonts().into_iter().map(|(_, n)| n).filter(|n| Some(*n) != main && !st.run_fonts.contains_key(*n)).map(str::to_owned).collect();
        names.sort();
        names.dedup();
        if names.is_empty() {
            return;
        }
        let (store, settings) = (st.fonts.clone(), &st.settings.fonts);
        let loaded: Vec<(String, Option<Arc<Font>>)> = names
            .into_iter()
            .map(|n| {
                let id = store.id_of(&n);
                let font = id.and_then(|id| store.load(id).inspect_err(|e| log::warn!("loading font {n}: {e}")).ok());
                let fixes = id.map(|id| settings.fix_for(&FontKey::from_local_id(id))).unwrap_or(settings.fix);
                let font = font.map(|f| Arc::new(if fixes.any() { fix::apply(&f, &fixes) } else { f }.with_composed_symbols()));
                (n, font)
            })
            .collect();
        cx.global_mut::<AppState>().run_fonts.extend(loaded);
    }

    /// After any text change: relayout, keep the caret visible, mark the draft dirty.
    fn edited(&mut self, cx: &mut Context<Self>) {
        self.relayout(cx);
        self.after_move(cx);
        self.dirty_draft = true;
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.caret_visible = true;
        self.reveal_caret = true;
        // The floating mini toolbar belongs to the selection: shown while text is selected and
        // hidden once the selection collapses. Pointer movement never hides it, so it can be
        // reached and clicked.
        self.mini_open = !self.doc.selection().is_empty();
        cx.notify();
    }

    /// Scroll so the caret is inside the viewport (run during paint, when geometry is fresh).
    fn reveal(&self, g: &Geom) {
        let c = self.layout.caret(self.doc.caret());
        let top = f32::from(g.screen(c.page, c.x, c.top).y - g.origin.y);
        let bottom = f32::from(g.screen(c.page, c.x, c.bottom).y - g.origin.y);
        let off = self.scroll.offset();
        let view_h = f32::from(self.scroll.bounds().size.height);
        let shown = -f32::from(off.y);
        if top < shown + 8.0 {
            self.scroll.set_offset(point(off.x, px(-(top - 8.0).max(0.0))));
        } else if bottom > shown + view_h - 8.0 {
            self.scroll.set_offset(point(off.x, px(-(bottom - view_h + 8.0))));
        }
    }

    // ---- actions ----

    fn move_by(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        self.doc.move_to(to, extend);
        self.after_move(cx);
    }
    fn line_edge(&self, end: bool) -> usize {
        let l = self.layout.lines[self.layout.line_of(self.doc.caret())];
        if end { l.end } else { l.start }
    }
    fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.left(false);
        self.after_move(cx);
    }
    fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.right(false);
        self.after_move(cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.left(true);
        self.after_move(cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.right(true);
        self.after_move(cx);
    }
    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.layout.vertical_move(self.doc.caret(), -1);
        self.move_by(to, false, cx);
    }
    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.layout.vertical_move(self.doc.caret(), 1);
        self.move_by(to, false, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.layout.vertical_move(self.doc.caret(), -1);
        self.move_by(to, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.layout.vertical_move(self.doc.caret(), 1);
        self.move_by(to, true, cx);
    }
    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.doc.word_left(self.doc.caret());
        self.move_by(to, false, cx);
    }
    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.doc.word_right(self.doc.caret());
        self.move_by(to, false, cx);
    }
    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.doc.word_left(self.doc.caret());
        self.move_by(to, true, cx);
    }
    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.doc.word_right(self.doc.caret());
        self.move_by(to, true, cx);
    }
    fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.line_edge(false);
        self.move_by(to, false, cx);
    }
    fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.line_edge(true);
        self.move_by(to, false, cx);
    }
    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.line_edge(false);
        self.move_by(to, true, cx);
    }
    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.line_edge(true);
        self.move_by(to, true, cx);
    }
    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(0, false, cx);
    }
    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        let n = self.doc.len();
        self.move_by(n, false, cx);
    }
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.backspace(false) {
            self.edited(cx);
        }
    }
    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.delete(false) {
            self.edited(cx);
        }
    }
    fn backspace_word(&mut self, _: &BackspaceWord, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.backspace(true) {
            self.edited(cx);
        }
    }
    fn delete_word(&mut self, _: &DeleteWord, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.delete(true) {
            self.edited(cx);
        }
    }
    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        self.type_text("\n", cx);
    }
    fn half_space(&mut self, _: &HalfSpace, _: &mut Window, cx: &mut Context<Self>) {
        self.type_text(&layout::HALF_SPACE.to_string(), cx);
    }
    /// 字符微调 on the selection (or, with `same`, on every equal character).
    /// 笔色 of the selection (`None` = default black). One undo step.
    pub fn set_colour(&mut self, c: Option<penkaku_core::profile::Rgb>, cx: &mut Context<Self>) {
        self.doc.set_attrs(|a| a.colour = c);
        self.edited(cx);
    }

    pub fn tune(&mut self, f: fn(&mut layout::Tuning), same: bool, cx: &mut Context<Self>) {
        if same {
            self.doc.tune_same_chars(f);
        } else {
            self.doc.tune(f);
        }
        self.edited(cx);
    }

    /// 应用至同字符: every character equal to a selected one takes the first selected char's
    /// 字体, 字号 and 微调. Each keeps its own 变形 unless `with_deform` (应用至同字符(同时变形)).
    pub fn apply_tune_to_same(&mut self, with_deform: bool, cx: &mut Context<Self>) {
        let sel = self.doc.selection();
        if sel.is_empty() {
            return;
        }
        let src = self.doc.document().attrs(sel.start).clone();
        self.doc.attrs_same_chars(|a| {
            a.font = src.font.clone();
            a.size_pt = src.size_pt;
            a.weight = src.weight;
            let mut t = src.tuning.unwrap_or_default();
            if !with_deform {
                t.reroll = a.tuning.map_or(0, |own| own.reroll);
            }
            a.tuning = (!t.is_identity()).then_some(t);
        });
        self.edited(cx);
    }

    pub fn set_align(&mut self, align: layout::Align, cx: &mut Context<Self>) {
        self.doc.set_align(align);
        self.edited(cx);
    }
    fn align_left(&mut self, _: &AlignLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.set_align(layout::Align::Left, cx);
    }
    fn align_center(&mut self, _: &AlignCenter, _: &mut Window, cx: &mut Context<Self>) {
        self.set_align(layout::Align::Center, cx);
    }
    fn align_right(&mut self, _: &AlignRight, _: &mut Window, cx: &mut Context<Self>) {
        self.set_align(layout::Align::Right, cx);
    }
    fn align_justify(&mut self, _: &AlignJustify, _: &mut Window, cx: &mut Context<Self>) {
        self.set_align(layout::Align::Justify, cx);
    }
    /// Tab / 首行缩进: the width comes from the handwriting style's range, keyed by the
    /// paragraph's first char, so toggling it off and on again gives the same indent.
    pub fn toggle_indent(&mut self, cx: &mut Context<Self>) {
        let style = cx.global::<AppState>().settings.style.handwriting.clone();
        self.doc.toggle_indent(|id| style.indent_width(id));
        self.edited(cx);
    }
    fn toggle_indent_action(&mut self, _: &ToggleIndent, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.next_inline_cell() {
            self.edited(cx);
        } else if table_mode(cx) {
            self.doc.next_cell();
            self.edited(cx);
        } else {
            self.toggle_indent(cx);
        }
    }
    fn prev_cell(&mut self, _: &PrevCell, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.prev_inline_cell() {
            self.after_move(cx);
        } else if table_mode(cx) {
            self.doc.prev_cell();
            self.after_move(cx);
        }
    }

    // ---- inline tables and flowcharts (see `insert_ui`) ----

    /// The inline table holding the caret.
    pub fn inline_table(&self) -> Option<penkaku_doc::edit::TableSpan> {
        self.doc.table_at(self.doc.caret())
    }
    /// The flowchart at the caret: its anchor index and Mermaid source.
    pub fn diagram_at_caret(&self) -> Option<(usize, String)> {
        self.doc.diagram_at(self.doc.caret())
    }
    /// Run an edit on the document (insert a table, add a row, …) and relayout when it did
    /// anything.
    pub fn edit_doc(&mut self, f: impl FnOnce(&mut EditDoc) -> bool, cx: &mut Context<Self>) -> bool {
        let done = f(&mut self.doc);
        if done {
            self.edited(cx);
        }
        done
    }

    // ---- table forms (see `table_ui`) ----

    /// Relayout now (the template changed under the document).
    pub fn relayout_now(&mut self, cx: &mut Context<Self>) {
        self.layout_key = None;
        self.relayout_if_changed(cx);
    }
    pub fn layout_doc(&self) -> &Document {
        &self.layout
    }
    pub fn doc_chars(&self) -> &[char] {
        self.doc.chars()
    }
    /// The body text's em (mm): what 排版体检 measures gaps against.
    fn em_mm(&self, cx: &App) -> f32 {
        let st = cx.global::<AppState>();
        let styles = self.doc.styles(st.settings.page.font_size * PT_PER_SIZE);
        let norm = explicit_layout_norm(&self.doc, &styles);
        penkaku_core::calibration::mm_per_unit_for_font_size(st.settings.page.font_size) * layout::EM_UNITS * norm
    }
    /// 排版体检: wide gaps, overflow and collisions on the laid-out page.
    pub fn layout_issues(&self, cx: &App) -> Vec<layout::inspect::Anomaly> {
        layout::inspect::inspect(&self.layout, self.doc.chars(), self.em_mm(cx))
    }
    /// 收紧大空隙 (`tighten`) or 基线拉平 on the selected lines (or every line) through 字符微调,
    /// one undo step; returns how many chars moved.
    pub fn fix_layout(&mut self, tighten: bool, cx: &mut Context<Self>) -> usize {
        use layout::inspect;
        let em = self.em_mm(cx);
        let (doc, chars) = (&self.layout, self.doc.chars());
        let lines = inspect::lines_of(doc, self.doc.selection());
        let moves: Vec<(usize, f32, f32)> = if tighten {
            inspect::tighten(doc, chars, lines, em).into_iter().map(|(k, dx)| (k, dx, 0.0)).collect()
        } else {
            inspect::align_baseline(doc, chars, lines, BASELINE_STRENGTH, em).into_iter().map(|(k, dy)| (k, 0.0, dy)).collect()
        };
        if !moves.is_empty() {
            self.doc.nudge(&moves);
            self.edited(cx);
        }
        moves.len()
    }
    pub fn caret_index(&self) -> usize {
        self.doc.caret()
    }
    /// Several replacements as one undo step (刷新数据, 批量建页).
    pub fn replace_many(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        self.doc.replace_many(edits);
        self.edited(cx);
    }
    /// Delete chars `r` (one undo step).
    pub fn delete_range(&mut self, r: Range<usize>, cx: &mut Context<Self>) {
        self.doc.select_range(r);
        self.doc.insert("");
        self.edited(cx);
    }
    /// Select chars `r` and scroll to them (查找).
    /// Scroll the desk to `y` px from the top (autotest).
    pub fn scroll_to(&mut self, y: f32, cx: &mut Context<Self>) {
        let x = self.scroll.offset().x;
        self.scroll.set_offset(point(x, px(-y)));
        cx.notify();
    }

    pub fn select(&mut self, r: Range<usize>, cx: &mut Context<Self>) {
        self.doc.select_range(r);
        self.after_move(cx);
    }
    /// 导入: add chars by `mode` (one undo step).
    pub fn import_chars(&mut self, chars: Vec<(char, Option<penkaku_doc::model::Attrs>)>, mode: penkaku_doc::import::ImportMode, cx: &mut Context<Self>) {
        let chars = if table_mode(cx) { chars.into_iter().map(|(c, a)| (if c == '\t' { layout::CELL_BREAK } else { c }, a)).collect() } else { chars };
        self.doc.import_chars(chars, mode);
        self.edited(cx);
    }
    /// The arrows 箭头写成一笔 would write in the selection (or everywhere).
    pub fn arrows_to_join(&self) -> Vec<char> {
        self.doc.arrows_to_join()
    }
    /// Run a 文本清理 on the selection (or everywhere); returns how many changes it made.
    pub fn clean(&mut self, f: impl FnOnce(&mut EditDoc) -> usize, cx: &mut Context<Self>) -> usize {
        let n = f(&mut self.doc);
        if n > 0 {
            self.edited(cx);
        }
        n
    }
    /// Blank lines at the top of each layout page, as char ranges including their newline.
    fn page_leading_blank_ranges(&self) -> Vec<Range<usize>> {
        let chars = self.doc.chars();
        let mut out = Vec::new();
        for page in 0..self.layout.pages.len().max(1) {
            let mut lines: Vec<&layout::LineInfo> = self.layout.lines.iter().filter(|l| l.page == page).collect();
            lines.sort_by_key(|l| l.start);
            for line in lines {
                if let Some(r) = blank_line_range(chars, line) {
                    out.push(r);
                } else {
                    break;
                }
            }
        }
        out.sort_by_key(|r| r.start);
        out.dedup();
        out
    }
    /// Remove blank lines at the top of every page until no page has one (removing a blank
    /// line can repaginate a new blank line onto another page). Returns lines removed.
    fn cascade_page_blank_lines(&mut self, cx: &mut Context<Self>) -> usize {
        let mut total = 0;
        for _ in 0..64 {
            let ranges = self.page_leading_blank_ranges();
            if ranges.is_empty() {
                break;
            }
            total += ranges.len();
            self.doc.replace_many(ranges.into_iter().map(|r| (r, String::new())).collect());
            self.relayout(cx);
        }
        total
    }
    /// 消除首行空行: no selection removes blank lines at the top of every page repeatedly
    /// (cascading repagination) and clears document-start blanks, all in one undo step. With a
    /// selection keeps the selection-based cleanup.
    pub fn remove_leading_blank_lines(&mut self, cx: &mut Context<Self>) -> usize {
        if !self.doc.selection().is_empty() {
            let n = self.doc.remove_leading_blank_lines();
            if n > 0 {
                self.edited(cx);
            }
            return n;
        }
        let mark = self.doc.undo_mark();
        let mut total = self.cascade_page_blank_lines(cx);
        if total == 0 {
            let n = self.doc.remove_leading_blank_lines();
            if n > 0 {
                self.relayout(cx);
                total = n;
            }
        }
        if total > 0 {
            self.doc.fold_undo_since(mark);
            self.dirty_draft = true;
            self.after_move(cx);
        }
        total
    }
    /// One-click 按手写整理. Order: remove current page-leading blanks (below-separator item 1),
    /// 统一为正文, then the character clean-ups (arrows → 标点半角 → 符号/中英/标点空格), then
    /// re-check page-leading blanks because text/layout edits can repaginate; everything is one
    /// undo step.
    pub fn clean_handwriting(&mut self, arrows: bool, cx: &mut Context<Self>) -> usize {
        let mark = self.doc.undo_mark();
        let whole_doc = self.doc.selection().is_empty();
        let mut total = if whole_doc { self.cascade_page_blank_lines(cx) } else { 0 };
        let unified = self.doc.unify_body_text();
        total += unified;
        let text_changes = self.doc.clean_for_handwriting(arrows);
        total += text_changes;
        if unified + text_changes > 0 {
            self.relayout(cx);
            if whole_doc {
                total += self.cascade_page_blank_lines(cx);
            }
        }
        if total > 0 {
            self.doc.fold_undo_since(mark);
            self.dirty_draft = true;
            self.after_move(cx);
        }
        total
    }
    /// 表格挤行: a row whose wrapped cells can each fit one line gets those cells shrunk; if
    /// another wrapped cell in the row cannot be compressed, candidates instead get a balanced
    /// two-line break (ABC\\nD → AB\\nCD); 3+ line cells caused by ASCII word-wrap get a
    /// balanced two-line break at their original size when they fit two lines. One undo step;
    /// returns (shrunk, balanced).
    pub fn squeeze_table_cells(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        let (edits, base_pt) = {
            let st = cx.global::<AppState>();
            let base_pt = st.settings.page.font_size * PT_PER_SIZE;
            let mut params = st.settings.page_params_with(st.active_template().map(|t| t.ruling()).unwrap_or_default());
            let (joins, tuning) = (self.doc.joins(), self.doc.tunings());
            let styles = self.doc.styles(base_pt);
            let by_id = self.doc.char_fonts().into_iter().filter_map(|(id, n)| st.run_fonts.get(n).cloned().flatten().map(|f| (id, f))).collect();
            let fonts = RunFonts { base: &*st.font_set, by_id };
            let blocks = self.doc.blocks();
            let d = self.doc.document();
            let norm = explicit_layout_norm(&self.doc, &styles);
            let adjusted: Vec<Option<layout::CharStyle>>;
            let flow_styles: &[Option<layout::CharStyle>] = if (norm - 1.0).abs() > 1e-6 {
                params.mm_per_unit *= norm;
                adjusted = styles
                    .iter()
                    .map(|st| match st {
                        Some(s) => Some(layout::CharStyle { scale: s.scale / norm, ..*s }),
                        None => Some(layout::CharStyle { scale: 1.0 / norm, ..Default::default() }),
                    })
                    .collect();
                &adjusted
            } else {
                &styles
            };
            let flow = layout::Flow {
                chars: self.doc.chars(),
                ids: self.doc.ids(),
                paras: d.paras(),
                joins: &joins,
                tuning: &tuning,
                styles: flow_styles,
                deform_cache: Some(&self.deform_cache),
                blocks: &blocks,
            };
            let sel = self.doc.selection();
            let within = if sel.is_empty() { 0..self.doc.len() } else { sel };
            (layout::adjust_table_cells(&flow, &fonts, &params, within), base_pt)
        };
        let (mut sizes, mut breaks) = (Vec::new(), Vec::new());
        for fix in edits {
            match fix {
                layout::TableCellFix::Shrink { range, factor } => sizes.push((range, factor)),
                layout::TableCellFix::Balance { at } => breaks.push(at),
            }
        }
        let (shrunk, balanced) = self.doc.apply_table_fixes(&sizes, &breaks, base_pt);
        if shrunk + balanced > 0 {
            self.edited(cx);
        }
        (shrunk, balanced)
    }
    /// Replace several ranges (替换 / 全部替换, one undo step).
    pub fn replace_ranges(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        self.doc.replace_many(edits);
        self.edited(cx);
    }
    /// How segment `seg` would be set on template `t` (a trial layout; nothing changes).
    pub fn trial_cell(&self, t: &Template, seg: usize, cx: &App) -> Option<layout::CellInfo> {
        let st = cx.global::<AppState>();
        let params = st.settings.page_params_with(t.ruling());
        self.lay_out(&params, cx).cells.into_iter().find(|c| c.seg == seg)
    }
    fn combine(&mut self, _: &Combine, window: &mut Window, cx: &mut Context<Self>) {
        match self.doc.toggle_combine() {
            Ok(()) => self.edited(cx),
            Err(msg) => window.push_notification(Notification::warning(msg), cx),
        }
    }
    /// 位置合理性检测: put the caret at the start of the next line with a misplaced mark.
    fn next_punct_issue(&mut self, _: &NextPunctIssue, _: &mut Window, cx: &mut Context<Self>) {
        let caret_line = self.layout.line_of(self.doc.caret());
        let issues = &self.layout.punct_issues;
        if let Some(&l) = issues.iter().find(|&&l| l > caret_line).or(issues.first()) {
            self.doc.move_to(self.layout.lines[l].start, false);
            self.after_move(cx);
        }
    }
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.select_all();
        self.after_move(cx);
    }
    /// The selection as plain text plus each char's formatting (JSON metadata, read back by
    /// our own paste; other programs see the text).
    fn copy_selection(&self, cx: &mut Context<Self>) {
        let (text, attrs) = (self.doc.selected_text(), self.doc.selected_attrs());
        cx.set_global(LastRichClip(Some((text.clone(), attrs.clone()))));
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(text, RichClip { v: 1, attrs }));
    }
    pub fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.has_selection() {
            self.copy_selection(cx);
        }
    }
    pub fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.has_selection() {
            self.copy_selection(cx);
            self.doc.insert("");
            self.edited(cx);
        }
    }
    pub fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        // Our own copy keeps its formatting. Clipboard tools (Windows clipboard history,
        // PowerToys) may re-put the text without our metadata: then the same text as our last
        // copy still gets that copy's formatting.
        let rich = item
            .entries()
            .iter()
            .find_map(|e| match e {
                ClipboardEntry::String(s) => s.metadata_json::<RichClip>().filter(|c| c.v == 1).map(|c| (s.text().clone(), c.attrs)),
                _ => None,
            })
            .or_else(|| {
                let text = item.text()?;
                cx.try_global::<LastRichClip>().and_then(|l| l.0.clone()).filter(|(t, _)| *t == text)
            });
        if let Some((text, attrs)) = rich {
            self.doc.insert_with_attrs(&text, &attrs);
            self.edited(cx);
            return;
        }
        if let Some(text) = item.text() {
            // Tab-separated text (from a spreadsheet) fills cells on a table form.
            let text = if table_mode(cx) { text.replace('\t', &layout::CELL_BREAK.to_string()) } else { text };
            self.type_text(&text, cx);
        }
    }
    pub fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.undo() {
            self.edited(cx);
        }
    }
    pub fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.doc.redo() {
            self.edited(cx);
        }
    }

    // ---- mouse ----

    fn index_at_point(&self, p: Point<Pixels>) -> Option<usize> {
        let g = self.geom.get()?;
        let (k, x, y) = g.unproject(p, self.layout.pages.len());
        Some(self.layout.index_at(k, x, y))
    }

    /// Layout point of the 书写原点 marker.
    fn origin_point(&self, cx: &App) -> (f32, f32) {
        self.origin_drag.unwrap_or_else(|| sheet(&cx.global::<AppState>().settings.page).origin_point(cx.global::<AppState>().settings.page.origin))
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        // An overflowing cell's warning badge opens the 内容溢出 dialog.
        if let Some(g) = self.geom.get() {
            let (k, x, y) = g.unproject(e.position, self.layout.pages.len().max(1));
            let hit = self.layout.overflowing().find(|c| c.page == k && x >= c.rect.0 && x <= c.rect.0 + BADGE_MM && y <= c.rect.1 && y >= c.rect.1 - BADGE_MM).copied();
            if let Some(info) = hit {
                crate::table_ui::open_overflow(cx.entity(), info, window, cx);
                return;
            }
        }
        // Grab the 书写原点 marker (drawn on every page; drag it on any).
        if let Some(g) = self.geom.get() {
            let (_, x, y) = g.unproject(e.position, self.layout.pages.len().max(1));
            let o = self.origin_point(cx);
            if (x - o.0).hypot(y - o.1) <= ORIGIN_GRAB_MM.max(8.0 / g.zoom) {
                self.origin_drag = Some(o);
                cx.notify();
                return;
            }
        }
        // Double-click on a flowchart edits its source.
        if e.click_count >= 2
            && let Some(k) = self.char_at_point(e.position)
            && let Some(edit) = self.doc.diagram_at(k).filter(|d| d.0 == k)
        {
            self.doc.move_to(k + 1, false);
            crate::insert_ui::open_diagram_dialog(cx.entity(), Some(edit), window, cx);
            return;
        }
        let Some(i) = self.index_at_point(e.position) else { return };
        if e.click_count >= 2 {
            let r = self.doc.word_at(i);
            self.doc.select_range(r);
        } else {
            self.doc.move_to(i, e.modifiers.shift);
            self.selecting = true;
        }
        self.after_move(cx);
    }
    /// The char whose box is under `p` (not a newline), if any.
    fn char_at_point(&self, p: Point<Pixels>) -> Option<usize> {
        let g = self.geom.get()?;
        let (k, x, y) = g.unproject(p, self.layout.pages.len().max(1));
        let chars = self.doc.chars();
        self.layout.boxes.iter().enumerate().position(|(i, b)| {
            let Some(l) = self.layout.lines.get(b.line) else { return false };
            b.page == k && x >= b.x0 && x < b.x1 && y <= l.top && y >= l.bottom && chars.get(i).is_some_and(|&c| c != '\n')
        })
    }

    /// Right click (before the page menu opens): outside the selection, a char under the pointer
    /// becomes the selection (so 字符微调 / 从此处 act on it), elsewhere the caret moves there.
    fn right_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let sel = self.doc.selection();
        let inside = |i: usize| !sel.is_empty() && sel.contains(&i);
        if let Some(i) = self.char_at_point(e.position) {
            if !inside(i) {
                self.doc.select_range(i..i + 1);
                self.after_move(cx);
            }
        } else if let Some(i) = self.index_at_point(e.position)
            && !inside(i)
        {
            self.doc.move_to(i, false);
            self.after_move(cx);
        }
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((start, offset)) = self.middle_pan {
            if e.pressed_button == Some(MouseButton::Middle) {
                let d = e.position - start;
                self.scroll.set_offset(point(offset.x - d.x, offset.y - d.y));
                cx.notify();
                return;
            }
            self.middle_pan = None;
        }
        if self.origin_drag.is_some()
            && let Some(g) = self.geom.get()
        {
            let (_, x, y) = g.unproject(e.position, self.layout.pages.len().max(1));
            self.origin_drag = Some((x, y));
            cx.notify();
            return;
        }
        if self.selecting
            && let Some(i) = self.index_at_point(e.position)
        {
            self.doc.move_to(i, true);
            self.after_move(cx);
        } else if !self.selecting && e.pressed_button.is_none() {
            self.track_hover(e.position, cx);
        }
    }
    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.selecting) {
            self.apply_painter(cx);
            cx.notify();
        }
        if let Some(p) = self.origin_drag.take() {
            let st = cx.global_mut::<AppState>();
            st.settings.page.origin = sheet(&st.settings.page).snap_origin(p, ORIGIN_SNAP_MM);
            st.save_settings();
            cx.notify();
        }
    }
    fn middle_down(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.middle_pan = Some((e.position, self.scroll.offset()));
        cx.notify();
    }
    fn middle_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.middle_pan.take().is_some() {
            cx.notify();
        }
    }
    fn scroll_zoom(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.modifiers.secondary(cx) {
            let dy = f32::from(e.delta.pixel_delta(px(16.)).y);
            self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 }, cx);
            cx.stop_propagation();
        }
    }

    fn caret_px_rect(&self, g: &Geom, i: usize) -> Bounds<Pixels> {
        let c = self.layout.caret(i);
        Bounds::from_corners(g.screen(c.page, c.x, c.top), g.screen(c.page, c.x, c.bottom) + point(px(2.0), px(0.0)))
    }
}

impl Focusable for DocView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for DocView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.doc.range_from_utf16(&range);
        *adjusted = Some(self.doc.range_to_utf16(&r));
        Some(self.doc.chars()[r].iter().collect())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.doc.range_to_utf16(&self.doc.selection()), reversed: self.doc.selection_reversed() })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.doc.marked().map(|r| self.doc.range_to_utf16(&r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.unmark();
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let r = range.map(|r| self.doc.range_from_utf16(&r));
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.doc.commit_text(r, &text);
        self.edited(cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = range.map(|r| self.doc.range_from_utf16(&r));
        // Selection inside the new text: UTF-16 → char offsets within `new_text`.
        let to_chars = |u: usize| {
            let mut acc = 0;
            for (i, c) in new_text.chars().enumerate() {
                if acc >= u {
                    return i;
                }
                acc += c.len_utf16();
            }
            new_text.chars().count()
        };
        let sel = new_selected.map(|s| to_chars(s.start)..to_chars(s.end));
        self.doc.set_marked(r, new_text, sel);
        self.edited(cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn bounds_for_range(&mut self, range: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let g = self.geom.get()?;
        Some(self.caret_px_rect(&g, self.doc.from_utf16(range.start)))
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.index_at_point(point).map(|i| self.doc.to_utf16(i))
    }
}

impl Render for DocView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme as _;
        let theme = cx.theme();
        let desk = crate::ribbon::chrome(cx).desk;
        let page_shadow = [
            BoxShadow { color: hsla(0., 0., 0., 0.10), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false },
            BoxShadow { color: hsla(0., 0., 0., 0.12), offset: point(px(0.), px(3.)), blur_radius: px(10.), spread_radius: px(0.), inset: false },
        ];
        // Paper is always white in both themes, so marks drawn on it use paper-contrast colours
        // instead of theme text colours that turn pale in dark mode.
        let (sel_color, caret_color, guide, missing_color) = (theme.selection, theme.primary, theme.border, MISSING_COLOUR);
        let writing_color = hsla(0.12, 0.9, 0.5, 1.0);
        let settings: &Settings = &cx.global::<AppState>().settings;
        let page = settings.page.clone();
        let page_prepaint = page.clone();
        let pages = self.layout.pages.len().max(1);
        let ui = settings.ui.clone();
        let page_w_px = page.paper.0 * self.zoom;
        let double = ui.double_page;
        let cols = page_cols(f32::from(self.scroll.bounds().size.width), page_w_px, pages, double);
        let rows = pages.div_ceil(cols);
        let total_h = GAP + rows as f32 * (page.paper.1 * self.zoom + GAP);
        let total_w = cols as f32 * page.paper.0 * self.zoom + (cols + 1) as f32 * GAP;

        let entity = cx.entity();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let layout_doc = self.layout.clone();
        let ink_of = self.ink_of.clone();
        let path_cache = self.paths.clone();
        let sel = self.doc.selection();
        let writing_hi = self.writing_highlight;
        let caret = self.doc.caret();
        let marked = self.doc.marked();
        let show_caret = focused && self.caret_visible && sel.is_empty();
        let zoom = self.zoom;
        let show_guides = cx.global::<AppState>().settings.ui.show_guides;
        let show_watermark = ui.page_watermark;
        let origin_pt = self.origin_point(cx);
        let geom_out = self.geom.clone();
        let menu_geom = self.geom.clone();
        let reveal = std::mem::take(&mut self.reveal_caret);
        let scroll = self.scroll.clone();
        let scroll_cols = self.scroll.clone();
        let this_reveal = entity.clone();
        let menu_entity = entity.clone();
        let mini = self.mini_bar(cx);

        let desk = div()
            .id("doc-desk")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(desk)
            .overflow_scroll()
            .track_scroll(&scroll)
            .map(|el| Self::format_actions(el, cx))
            .on_action(cx.listener(Self::move_left))
            .on_action(cx.listener(Self::move_right))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::backspace_word))
            .on_action(cx.listener(Self::delete_word))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::half_space))
            .on_action(cx.listener(Self::align_left))
            .on_action(cx.listener(Self::align_center))
            .on_action(cx.listener(Self::align_right))
            .on_action(cx.listener(Self::align_justify))
            .on_action(cx.listener(Self::toggle_indent_action))
            .on_action(cx.listener(Self::prev_cell))
            .on_action(cx.listener(Self::combine))
            .on_action(cx.listener(Self::next_punct_issue))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::middle_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::middle_up))
            // A file dropped on the page is imported (导入).
            .on_drop(cx.listener(|_, paths: &ExternalPaths, w, cx| {
                if let Some(p) = paths.paths().first() {
                    crate::import_ui::import_path(cx.entity(), p.clone(), w, cx);
                }
            }))
            .on_scroll(cx.listener(Self::scroll_zoom))
            .cursor(CursorStyle::IBeam)
            .child(
                canvas(
                    move |bounds, window, _cx| {
                        // `cols` came from the viewport width of the last frame; after a resize,
                        // draw once more with the new width.
                        if page_cols(f32::from(scroll_cols.bounds().size.width), page_w_px, pages, double) != cols {
                            window.refresh();
                        }
                        let g = Geom::new(bounds, &page_prepaint, zoom, cols);
                        geom_out.set(Some(g));
                        g
                    },
                    move |bounds, g, window, cx| {
                        let _timer = crate::perf::PaintTimer::start();
                        // Only pages inside the scrolled viewport are painted.
                        let clip = window.content_mask().bounds;
                        let visible: Vec<usize> = (0..pages).filter(|&k| Bounds::new(g.page_origin(k), size(px(g.page_w), px(g.page_h + GAP))).intersects(&clip)).collect();
                        let on_screen = |k: usize| visible.binary_search(&k).is_ok();
                        let mut cache = path_cache.borrow_mut();
                        cache.reset_unless(Arc::as_ptr(&layout_doc) as usize, g.zoom);
                        // Pages.
                        for &k in &visible {
                            let o = g.page_origin(k);
                            let paper = Bounds::new(o, size(px(g.page_w), px(g.page_h)));
                            // Word's sheet: soft drop shadow on the grey desk.
                            window.paint_drop_shadows(paper, Corners::default(), &page_shadow);
                            window.paint_quad(fill(paper, gpui_kit::white()));
                            let ruled = layout_doc.pages.get(k).is_some_and(|p| !p.guides.is_empty());
                            if !ruled {
                                let (l, t, r, b) = page.margins;
                                let guides = Bounds::from_corners(
                                    o + point(px(l * g.zoom), px(t * g.zoom)),
                                    o + point(px(g.page_w - r * g.zoom), px(g.page_h - b * g.zoom)),
                                );
                                window.paint_quad(outline(guides, guide.opacity(0.5), BorderStyle::Dashed));
                            }
                        }
                        if show_watermark {
                            paint_watermark(window, cx, &g, &visible);
                        }
                        // 行号 / 页码 (preview only).
                        paint_numbers(window, cx, &g, &layout_doc, &visible, ui.line_numbers, ui.page_numbers);
                        // Template ruling (pre-printed on the paper; never plotted).
                        if show_guides {
                            for &k in &visible {
                                let o = g.page_origin(k);
                                let paths = cache.page(k, || PagePaths::build(&layout_doc, &ink_of, &g, k));
                                if let Some(p) = &paths.guides {
                                    window.paint_path(translated(p, o), GUIDE_COLOUR);
                                }
                            }
                        }
                        // 书写中: the char at the device's current line progress.
                        if let Some(bx) = writing_hi.and_then(|i| layout_doc.boxes.get(i)).filter(|b| on_screen(b.page)) {
                            let line = layout_doc.lines[bx.line];
                            let x1 = if bx.x1 > bx.x0 { bx.x1 } else { bx.x0 + 2.0 };
                            let rect = Bounds::from_corners(g.screen(bx.page, bx.x0, line.top), g.screen(bx.page, x1, line.bottom));
                            window.paint_quad(fill(rect, writing_color.opacity(0.28)));
                            window.paint_quad(outline(rect, writing_color.opacity(0.9), BorderStyle::Solid));
                        }
                        // Selection.
                        for i in sel.clone() {
                            let bx = layout_doc.boxes[i];
                            if !on_screen(bx.page) {
                                continue;
                            }
                            let line = layout_doc.lines[bx.line];
                            let x1 = if bx.x1 > bx.x0 { bx.x1 } else { bx.x0 + 2.0 };
                            let rect = Bounds::from_corners(g.screen(bx.page, bx.x0, line.top), g.screen(bx.page, x1, line.bottom));
                            window.paint_quad(fill(rect, sel_color.opacity(0.35)));
                        }
                        // Missing glyphs: dashed placeholder boxes.
                        for bx in layout_doc.missing_at.iter().filter_map(|&i| layout_doc.boxes.get(i)).filter(|bx| on_screen(bx.page)) {
                            {
                                let line = layout_doc.lines[bx.line];
                                let pad = (line.top - line.bottom) * 0.2;
                                let rect = Bounds::from_corners(
                                    g.screen(bx.page, bx.x0 + 0.3, line.top - pad),
                                    g.screen(bx.page, bx.x1 - 0.3, line.bottom + pad),
                                );
                                window.paint_quad(outline(rect, missing_color, BorderStyle::Dashed));
                            }
                        }
                        // Picture spaces: dashed boxes (screen only; the pen writes just 「图k」).
                        for s in layout_doc.pictures.iter().filter(|s| on_screen(s.page)) {
                            let rect = Bounds::from_corners(g.screen(s.page, s.x, s.top), g.screen(s.page, s.x + s.w, s.top - s.h));
                            window.paint_quad(outline(rect, GUIDE_COLOUR, BorderStyle::Dashed));
                        }
                        // Ink.
                        for &k in &visible {
                            let o = g.page_origin(k);
                            let paths = cache.page(k, || PagePaths::build(&layout_doc, &ink_of, &g, k));
                            for (colour, p) in &paths.ink {
                                window.paint_path(translated(p, o), *colour);
                            }
                        }
                        drop(cache);
                        // 内容溢出: a warning badge in each overflowing cell's top-left corner.
                        for c in layout_doc.overflowing().filter(|c| on_screen(c.page)) {
                            let a = g.screen(c.page, c.rect.0, c.rect.1);
                            let side = px(BADGE_MM * g.zoom);
                            window.paint_quad(fill(Bounds::new(a, size(side, side)), missing_color));
                            window.paint_quad(fill(Bounds::new(a + point(side * 0.42, side * 0.18), size(side * 0.16, side * 0.45)), gpui_kit::white()));
                            window.paint_quad(fill(Bounds::new(a + point(side * 0.42, side * 0.7), size(side * 0.16, side * 0.14)), gpui_kit::white()));
                        }
                        // 书写原点: a blue ring where the pen tip must stand at job start.
                        let ring = px((1.6 * g.zoom).max(5.0));
                        for &k in &visible {
                            let c = g.screen(k, origin_pt.0, origin_pt.1);
                            let b = Bounds::new(c - point(ring, ring), size(ring * 2.0, ring * 2.0));
                            window.paint_quad(quad(b, ring, transparent_black(), px(2.0), ORIGIN_BLUE, BorderStyle::Solid));
                        }
                        // IME composition underline.
                        if let Some(m) = marked.clone() {
                            for i in m {
                                let bx = layout_doc.boxes[i];
                                let line = layout_doc.lines[bx.line];
                                let y = line.bottom + (line.top - line.bottom) * 0.08;
                                let rect = Bounds::from_corners(g.screen(bx.page, bx.x0, y), g.screen(bx.page, bx.x1, y) + point(px(0.), px(1.5)));
                                window.paint_quad(fill(rect, caret_color));
                            }
                        }
                        // Caret.
                        if show_caret {
                            let c = layout_doc.caret(caret);
                            let rect = Bounds::from_corners(g.screen(c.page, c.x, c.top), g.screen(c.page, c.x, c.bottom) + point(px(2.0), px(0.0)));
                            window.paint_quad(fill(rect, caret_color));
                        }
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                        if reveal {
                            this_reveal.read(cx).reveal(&g);
                        }
                    },
                )
                .w_full()
                .min_w(px(total_w))
                .h(px(total_h)),
            )
            .context_menu(move |m, window, cx| {
                // On the 书写原点 marker: ChiXie3's origin menu; elsewhere the edit commands.
                let near_origin = menu_geom.get().is_some_and(|g| {
                    let (_, x, y) = g.unproject(window.mouse_position(), pages);
                    (x - origin_pt.0).hypot(y - origin_pt.1) <= ORIGIN_GRAB_MM.max(8.0 / g.zoom)
                });
                if near_origin {
                    let set = |o: penkaku_core::profile::Origin| {
                        move |_: &ClickEvent, _w: &mut Window, cx: &mut App| {
                            let st = cx.global_mut::<AppState>();
                            st.settings.page.origin = o;
                            st.save_settings();
                            cx.refresh_windows();
                        }
                    };
                    use penkaku_core::profile::Origin;
                    use gpui_kit::component::menu::PopupMenuItem;
                    m.label("书写原点：请确保笔尖在此位置处")
                        .item(PopupMenuItem::new("移至纸张起点").on_click(set(Origin::Paper)))
                        .item(PopupMenuItem::new("移至框线起点").on_click(set(Origin::Frame)))
                        .item(PopupMenuItem::new("自定义原点位置：拖动蓝色圆圈").disabled(true))
                } else {
                    use crate::app::menu as am;
                    use crate::app::tune::{STEP_MM, STEP_PCT};
                    use gpui_kit::component::menu::PopupMenuItem;
                    let table = table_mode(cx);
                    let has_sel = !menu_entity.read(cx).doc.selection().is_empty();
                    const TUNES: [(&str, TuneFn); 10] = [
                        ("上移 0.2 mm", |t| t.dy_mm -= STEP_MM),
                        ("下移 0.2 mm", |t| t.dy_mm += STEP_MM),
                        ("左移 0.2 mm", |t| t.dx_mm -= STEP_MM),
                        ("右移 0.2 mm", |t| t.dx_mm += STEP_MM),
                        ("放大 5%", |t| t.scale *= 1.0 + STEP_PCT),
                        ("缩小 5%", |t| t.scale *= 1.0 - STEP_PCT),
                        ("变胖 5%", |t| t.width *= 1.0 + STEP_PCT),
                        ("变瘦 5%", |t| t.width *= 1.0 - STEP_PCT),
                        ("换一种变形", |t| t.reroll = t.reroll.wrapping_add(1)),
                        ("恢复默认", |t| *t = layout::Tuning::default()),
                    ];
                    let tune_entity = menu_entity.clone();
                    let m = m
                        .menu("剪切", Box::new(Cut))
                        .menu("复制", Box::new(Copy))
                        .menu("粘贴", Box::new(Paste))
                        .separator()
                        .menu("全选", Box::new(SelectAll))
                        .menu("查找…", Box::new(crate::find_bar::OpenFind))
                        .separator()
                        .submenu("字符微调", window, cx, move |m, _w, _cx| {
                            let m = TUNES.iter().enumerate().fold(m, |m, (k, &(label, f))| {
                                let e = tune_entity.clone();
                                let it = PopupMenuItem::new(label).disabled(!has_sel).on_click(move |_, _w, cx| e.update(cx, |d, cx| d.tune(f, false, cx)));
                                if k == 4 || k == 8 { m.separator().item(it) } else { m.item(it) }
                            });
                            m.separator().menu("微调面板…", Box::new(am::OpenTune))
                        })
                        .separator()
                        .menu("从此处开始书写", Box::new(am::WriteFromHere))
                        .submenu("书写此页", window, cx, |m, _w, _cx| m.menu("直接书写", Box::new(am::WritePage)).menu("上传SD卡书写", Box::new(am::WritePageSd)))
                        .menu("工作区巡边", Box::new(am::PatrolPage))
                        .menu("绘制框架线", Box::new(am::DrawFrame))
                        .menu("从这里断点续写", Box::new(am::ResumeHere))
                        .menu("局部重写选中的文字", Box::new(am::RedoSelection));
                    if table {
                        m.separator()
                            .submenu("刷新数据", window, cx, |m, _w, _cx| m.menu("本页", Box::new(am::RefreshPage)).menu("所有页", Box::new(am::RefreshAll)))
                            .menu("批量溢出", Box::new(am::BatchOverflow))
                    } else {
                        m
                    }
                }
            });
        // Always-visible vertical/horizontal scrollbar over the desk, as a sibling of the
        // scrolling element so it stays in the viewport instead of scrolling with the pages.
        // The mini toolbar lives in its own clipped overlay too: it must stay inside the document
        // pane instead of scrolling with the pages or floating over the ribbon/status bar.
        let mini_layer = mini.map(|bar| Self::format_actions(div().id("mini-layer").absolute().inset_0().overflow_hidden(), cx).child(bar));
        div()
            .relative()
            .size_full()
            .child(desk)
            .children(mini_layer)
            .child(div().absolute().inset_0().child(Scrollbar::new(&scroll).mode(ScrollbarMode::Always).viewport_from_layout()))
    }
}

/// One blank line's char range (including its newline) when `line` is blank (only whitespace).
fn blank_line_range(chars: &[char], line: &layout::LineInfo) -> Option<Range<usize>> {
    let start = line.start.min(chars.len());
    let end = line.end.min(chars.len());
    if start > end {
        return None;
    }
    if start == end {
        return (chars.get(start) == Some(&'\n')).then_some(start..start + 1);
    }
    if !chars[start..end].iter().all(|c| c.is_whitespace()) {
        return None;
    }
    if chars.get(end) == Some(&'\n') {
        Some(start..end + 1)
    } else if end == chars.len() {
        Some(start..end)
    } else {
        None
    }
}

/// 页码水印: a faint, large page number in the centre of each page (view only).
fn paint_watermark(window: &mut Window, cx: &mut App, g: &Geom, visible: &[usize]) {
    let size_f = (g.page_w.min(g.page_h) * 0.13).clamp(18.0, 320.0);
    let size = px(size_f);
    let colour = hsla(0.0, 0.0, 0.45, 0.22);
    let font = window.text_style().font();
    for &k in visible {
        let s: SharedString = format!("第 {} 页", k + 1).into();
        let run = TextRun { len: s.len(), font: font.clone(), color: colour, background_color: None, underline: None, strikethrough: None };
        let shaped = window.text_system().shape_line(s, size, &[run], None);
        let o = g.page_origin(k);
        let x = o.x + px(g.page_w / 2.0) - shaped.width / 2.0;
        let y = o.y + px(g.page_h / 2.0) - size * 0.6;
        let _ = shaped.paint(point(x, y), size * 1.2, TextAlign::Left, None, window, cx);
    }
}

/// 行号 in the left margin (counted per page) and 第 n 页 under each page.
#[allow(clippy::too_many_arguments)]
fn paint_numbers(window: &mut Window, cx: &mut App, g: &Geom, d: &Document, visible: &[usize], lines: bool, page_nums: bool) {
    if !lines && !page_nums {
        return;
    }
    let size = px((3.0 * g.zoom).clamp(8.0, 12.0));
    let colour = hsla(0.0, 0.0, 0.55, 1.0);
    let font = window.text_style().font();
    let mut text = |window: &mut Window, s: String, at: Point<Pixels>, right: bool| {
        let s: SharedString = s.into();
        let run = TextRun { len: s.len(), font: font.clone(), color: colour, background_color: None, underline: None, strikethrough: None };
        let shaped = window.text_system().shape_line(s, size, &[run], None);
        let x = if right { at.x - shaped.width } else { at.x - shaped.width / 2.0 };
        let _ = shaped.paint(point(x, at.y - size * 0.6), size * 1.2, TextAlign::Left, None, window, cx);
    };
    if lines {
        let mut n = 0;
        let mut page = usize::MAX;
        for l in &d.lines {
            if l.page != page {
                (page, n) = (l.page, 0);
            }
            n += 1;
            if visible.binary_search(&l.page).is_err() {
                continue;
            }
            let mid = g.screen(l.page, 0.0, (l.top + l.bottom) / 2.0);
            text(window, n.to_string(), mid - point(px(2.0 * g.zoom), px(0.0)), true);
        }
    }
    if page_nums {
        for &k in visible {
            let o = g.page_origin(k);
            // In the gap under the page, where the template's ruling can't cover it.
            let at = o + point(px(g.page_w / 2.0), px(g.page_h + GAP / 2.0));
            text(window, format!("第 {} 页", k + 1), at, false);
        }
    }
}

/// Clipboard metadata of a copy from the editor: each char's formatting.
#[derive(serde::Serialize, serde::Deserialize)]
struct RichClip {
    v: u32,
    attrs: Vec<penkaku_doc::model::Attrs>,
}

/// The editor's last copy (text and formatting), for when the clipboard comes back without
/// our metadata.
struct LastRichClip(Option<(String, Vec<penkaku_doc::model::Attrs>)>);

impl Global for LastRichClip {}

/// The 书写原点 marker: grab radius and corner snap (mm).
const ORIGIN_GRAB_MM: f32 = 2.5;
/// Side of the 内容溢出 badge (mm).
const BADGE_MM: f32 = 3.0;

/// The active template is a table form.
fn table_mode(cx: &App) -> bool {
    matches!(cx.global::<AppState>().active_template().map(|t| t.kind), Some(penkaku_template::TemplateKind::Table(_)))
}
const ORIGIN_SNAP_MM: f32 = 2.0;
const ORIGIN_BLUE: Hsla = Hsla { h: 0.58, s: 0.85, l: 0.5, a: 0.9 };

fn sheet(p: &PageSettings) -> penkaku_output::Sheet {
    penkaku_output::Sheet { paper: p.paper, margins: p.margins }
}

/// Light-blue ruling lines; dashed ones are cut into 1.2 mm dashes.
pub fn paint_guides(window: &mut Window, guides: &[penkaku_core::layout::Guide], to_px: impl Fn(f32, f32) -> Point<Pixels>, _zoom: f32) {
    if let Some(path) = guide_path(guides, to_px) {
        window.paint_path(path, GUIDE_COLOUR);
    }
}

const GUIDE_COLOUR: Hsla = Hsla { h: 210.0 / 360.0, s: 0.65, l: 0.55, a: 0.55 };
/// Missing-glyph boxes and overflow badges on the white paper.
const MISSING_COLOUR: Hsla = Hsla { h: 0.0, s: 0.72, l: 0.45, a: 1.0 };

/// Built page paths, keyed by the layout (its `Arc` address) and zoom; cleared when either
/// changes. Paths are in page-local px (page top-left = 0, 0) and moved into place per frame.
#[derive(Default)]
struct PathCache {
    key: (usize, u32),
    pages: HashMap<usize, Rc<PagePaths>>,
}

impl PathCache {
    fn reset_unless(&mut self, layout: usize, zoom: f32) {
        let key = (layout, zoom.to_bits());
        if self.key != key {
            self.key = key;
            self.pages.clear();
        }
    }

    fn page(&mut self, k: usize, build: impl FnOnce() -> PagePaths) -> Rc<PagePaths> {
        self.pages.entry(k).or_insert_with(|| Rc::new(build())).clone()
    }
}

struct PagePaths {
    guides: Option<Path<Pixels>>,
    /// One path per pen colour and 轻重 (heavier is drawn thicker).
    ink: Vec<(Hsla, Path<Pixels>)>,
}

impl PagePaths {
    fn build(d: &Document, ink_of: &[(Option<penkaku_core::profile::Rgb>, f32)], g: &Geom, k: usize) -> Self {
        let o = g.page_origin(k);
        let local = |x: f32, y: f32| g.screen(k, x, y) - o;
        let Some(p) = d.pages.get(k) else { return Self { guides: None, ink: Vec::new() } };
        let guides = guide_path(&p.guides, local);
        let stroke_w = (0.35 * g.zoom).clamp(0.6, 2.5);
        // (colour, 轻重 in half steps): one path each.
        let pen_at = |i: usize| p.stroke_chars.get(i).and_then(|&c| ink_of.get(c)).map_or((None, 0), |&(c, w)| (c, (w * 2.0).round() as i8));
        let mut inks: Vec<(Option<penkaku_core::profile::Rgb>, i8)> = vec![(None, 0)];
        for i in 0..p.strokes.len() {
            if !inks.contains(&pen_at(i)) {
                inks.push(pen_at(i));
            }
        }
        let mut ink = Vec::new();
        for pen in inks {
            let mut path = PathBuilder::stroke(px(stroke_w * (1.0 + 0.1 * f32::from(pen.1)).max(0.3)));
            let mut any = false;
            for s in p.strokes.iter().enumerate().filter(|(i, _)| pen_at(*i) == pen).map(|(_, s)| s) {
                let mut pts = s.iter().map(|&(x, y)| local(x, y));
                let Some(first) = pts.next() else { continue };
                path.move_to(first);
                any = true;
                let mut drew = false;
                for q in pts {
                    path.line_to(q);
                    drew = true;
                }
                if !drew {
                    path.line_to(first + point(px(0.6), px(0.6)));
                }
            }
            if any && let Ok(path) = path.build() {
                let colour = pen.0.map_or(gpui_kit::black(), |[r, g, b]| Hsla::from(Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }));
                ink.push((colour, path));
            }
        }
        Self { guides, ink }
    }
}

/// `p` moved by `by` (a cached page-local path put in place for this frame).
fn translated(p: &Path<Pixels>, by: Point<Pixels>) -> Path<Pixels> {
    let mut p = p.clone();
    p.bounds.origin += by;
    for v in &mut p.vertices {
        v.xy_position += by;
    }
    p
}

/// The template's ruling as one stroked path (dashed guides as short segments).
fn guide_path(guides: &[penkaku_core::layout::Guide], to_px: impl Fn(f32, f32) -> Point<Pixels>) -> Option<Path<Pixels>> {
    if guides.is_empty() {
        return None;
    }
    let mut path = PathBuilder::stroke(px(1.0));
    for gd in guides {
        if gd.dashed {
            let (dx, dy) = (gd.b.0 - gd.a.0, gd.b.1 - gd.a.1);
            let len = (dx * dx + dy * dy).sqrt();
            let n = (len / 1.2).floor().max(1.0) as usize;
            for k in (0..n).step_by(2) {
                let t0 = k as f32 / n as f32;
                let t1 = ((k + 1) as f32 / n as f32).min(1.0);
                path.move_to(to_px(gd.a.0 + dx * t0, gd.a.1 + dy * t0));
                path.line_to(to_px(gd.a.0 + dx * t1, gd.a.1 + dy * t1));
            }
        } else {
            path.move_to(to_px(gd.a.0, gd.a.1));
            path.line_to(to_px(gd.b.0, gd.b.1));
        }
    }
    path.build().ok()
}

#[cfg(test)]
mod geom_tests {
    use super::*;

    #[core::prelude::v1::test]
    fn explicit_sizes_normalize_layout_base() {
        let mut d = EditDoc::from_text("ab");
        // Plain text inherits the page default: no normalization.
        assert_eq!(explicit_layout_norm(&d, &d.styles(35.0)), 1.0);
        d.select_range(0..2);
        d.set_attrs(|a| a.size_pt = Some(21.0));
        let norm_35 = explicit_layout_norm(&d, &d.styles(35.0));
        let norm_24 = explicit_layout_norm(&d, &d.styles(24.0));
        assert!((norm_35 - 0.6).abs() < 1e-5, "{norm_35}");
        assert!((norm_24 - 0.875).abs() < 1e-5, "{norm_24}");
        // The font size cancels out of the actual layout base.
        assert!((1.75 * norm_35 - 1.2 * norm_24).abs() < 1e-5);
    }

    #[core::prelude::v1::test]
    fn blank_line_range_reads_empty_and_whitespace_lines() {
        let line = |start, end| layout::LineInfo { page: 0, top: 0.0, bottom: 0.0, start, end, right: 0.0 };
        let chars: Vec<char> = "\n \n甲\n".chars().collect();
        assert_eq!(blank_line_range(&chars, &line(0, 0)), Some(0..1));
        assert_eq!(blank_line_range(&chars, &line(1, 2)), Some(1..3));
        assert_eq!(blank_line_range(&chars, &line(3, 4)), None);
        assert_eq!(blank_line_range(&chars, &line(5, 5)), None);
    }

    #[core::prelude::v1::test]
    fn double_page_places_pages_in_rows_of_two_and_hit_tests_back() {
        let page = PageSettings::default();
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(2000.), px(1000.)));
        let g = Geom::new(bounds, &page, 2.0, 2);
        let (o0, o1, o2) = (g.page_origin(0), g.page_origin(1), g.page_origin(2));
        assert_eq!(o0.y, o1.y);
        assert!(o1.x > o0.x && o2.x == o0.x && o2.y > o0.y);
        // A point in the writable area of each page maps back to that page.
        for k in 0..3 {
            let (pk, x, y) = g.unproject(g.screen(k, 10.0, -10.0), 3);
            assert_eq!(pk, k);
            assert!((x - 10.0).abs() < 1e-3 && (y + 10.0).abs() < 1e-3);
        }
        // Single page: one column.
        let g1 = Geom::new(bounds, &page, 2.0, 1);
        assert_eq!(g1.page_origin(1).x, g1.page_origin(0).x);
    }

    #[core::prelude::v1::test]
    fn columns_follow_viewport_width() {
        let pw = 210.0 * ZOOM_100 * 0.3; // A4 at 30 %
        assert_eq!(page_cols(1600.0, pw, 20, false), ((1600.0 - GAP) / (pw + GAP)) as usize);
        assert!(page_cols(1600.0, pw, 20, false) > 2);
        // Never more columns than pages; 100 % in a narrow window stays one page wide.
        assert_eq!(page_cols(1600.0, pw, 2, false), 2);
        assert_eq!(page_cols(800.0, 210.0 * ZOOM_100, 5, false), 1);
        // 双页 keeps two even when they do not fit.
        assert_eq!(page_cols(800.0, 210.0 * ZOOM_100, 5, true), 2);
        assert!((ZOOM_MIN / ZOOM_100 - 0.1).abs() < 1e-6 && (ZOOM_MAX / ZOOM_100 - 5.0).abs() < 1e-6);
    }
}
