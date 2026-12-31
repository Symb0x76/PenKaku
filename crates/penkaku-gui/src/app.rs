//! Main window state, event subscriptions and top-level layout.

mod backstage;
mod chrome;
mod files;
pub(crate) mod fonts_ctl;
mod formatting;
pub(crate) mod menu;
mod print;
mod resume;
mod rewrite;
mod ribbon_tabs;
mod sd;
pub(crate) mod templates_ctl;
pub(crate) mod tune;
mod writing;

use std::path::PathBuf;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::SelectState;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penkaku_core::config::ThemePreference;
use penkaku_device::device::{DeviceHandle, Event as DevEvent};
use penkaku_doc::EditDoc;

pub use backstage::Stage;
pub(crate) use chrome::PaneMode;
pub(crate) use formatting::fmt_num;
pub(crate) use writing::PageTool;
pub use crate::nav_pane::NavTab as NavTabPub;

use crate::device::DevicePanel;
use crate::doc_view::{self, DocView};
use crate::file_ops;
use crate::font_preview::FontItem;
use crate::fonts::FontsView;
use crate::ribbon::{self, RIBBON_H};
use crate::state::AppState;
use crate::style_dialog::StyleDialog;
use crate::templates_view::{TemplateEvent, TemplatesView};

pub const TABS: [&str; 5] = ["开始", "页面", "手写", "设备", "视图"];
pub const TAB_DEVICE: usize = 3;

pub struct PenKakuApp {
    pub tab: usize,
    pub fonts: Entity<FontsView>,
    pub doc: Entity<DocView>,
    pub device: Entity<DevicePanel>,
    pub templates: Entity<TemplatesView>,
    /// Right-hand device task pane (opens on connect / job start).
    pub show_pane: bool,
    /// Full-window 文件 view; `None` shows the document.
    pub backstage: Option<Stage>,
    ribbon_collapsed: bool,
    font_size: Entity<InputState>,
    line_height: Entity<InputState>,
    char_spacing: Entity<InputState>,
    font_select: Entity<SelectState<Vec<FontItem>>>,
    /// What the font / size boxes last showed (selection?, font, size): see `sync_format_boxes`.
    format_shown: Option<(bool, Option<Option<String>>, Option<f32>)>,
    /// Only the latest scan, preview batch and role load may publish to AppState.
    library_scan: Task<()>,
    font_scan: Task<()>,
    font_reload: Task<()>,
    /// File writes must finish before another operation can change the same folder.
    library_write: Task<()>,
    style_dialog: Entity<StyleDialog>,
    backstage_focus: FocusHandle,
    /// Where 保存 writes; `None` until 另存为, or 打开 of one of our documents (`.chx` saves as `.docx`).
    file: Option<PathBuf>,
    /// Name shown in the title bar (opened or saved file, without `.docx`); `None` = 文档1.
    doc_name: Option<String>,
    zoom_slider: Entity<SliderState>,
    /// Last title pushed to the OS window (taskbar).
    win_title: String,
    /// 断点续写 card and the break point of the last interrupted job.
    pub(crate) resume: resume::Resume,
    /// Page of the running 书写 job (not 巡边 / 框线): when it ends done, the next page is
    /// selected and the user is asked to change the sheet.
    writing: Option<usize>,
    /// 换纸 card: the page just written and the next one (selected, waiting for 书写).
    pub(crate) sheet_change: Option<(usize, usize)>,
    /// Which view the right-hand task pane shows.
    pub(crate) pane_mode: PaneMode,
    /// 字符微调: the 全局字体修复 section is expanded.
    pub(crate) tune_fix_open: bool,
    /// 查找 / 替换 bar above the page.
    find_bar: Entity<crate::find_bar::FindBar>,
    find_open: bool,
    /// 导航 pane (搜索 / 缺字) left of the page.
    nav: Entity<crate::nav_pane::NavPane>,
    nav_open: bool,
    /// Library folders watched for added / removed fonts.
    library_watch: Option<fonts_ctl::LibraryWatch>,
    /// Template folders watched for added / changed / removed templates.
    template_watch: Option<templates_ctl::TemplateWatch>,
    /// 文件 › 新建 gallery filters.
    pub(crate) gallery: templates_ctl::Gallery,
    _device_events: Task<()>,
    _autosave: Task<()>,
    _subs: Vec<Subscription>,
}

impl PenKakuApp {
    pub fn new(
        device: DeviceHandle,
        device_events: async_channel::Receiver<DevEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fonts = cx.new(|cx| FontsView::new(window, cx));
        let (initial, restored_name, restored_file) = match file_ops::open_draft(&cx.global::<AppState>().settings_path) {
            Ok(l) => {
                let st = cx.global::<AppState>();
                (l.doc, st.settings.ui.last_doc_name.clone(), st.settings.ui.last_doc_path.clone())
            }
            Err(_) => (EditDoc::from_text("你好，PenKaku！\n春眠不觉晓，处处闻啼鸟。"), None, None),
        };
        // A document whose every visible char carries the same explicit font adopts it as the
        // document default (main font) on load, so the font picker no longer shows a different
        // default before/after selecting text.
        if let Some(name) = crate::doc_view::uniform_explicit_font(&initial)
            && let Some(id) = cx.global::<AppState>().fonts.id_of(&name)
        {
            let key = penkaku_core::font::library::FontKey::from_local_id(id);
            let st = cx.global_mut::<AppState>();
            if st.settings.fonts.roles.main.as_ref() != Some(&key) {
                st.settings.fonts.roles.main = Some(key.clone());
                st.settings.page.font_id = key.cloud_id();
                st.save_settings();
            }
        }
        let doc = cx.new(|cx| DocView::new(initial, window, cx));
        let find_bar = cx.new(|cx| crate::find_bar::FindBar::new(doc.clone(), window, cx));
        let nav = cx.new(|cx| crate::nav_pane::NavPane::new(doc.clone(), window, cx));
        let page = cx.global::<AppState>().settings.page.clone();
        let font_size = cx.new(|cx| InputState::new(window, cx).step(5.0).min(5.0).max(1000.0).default_value(fmt_num(page.font_size)));
        let line_height = cx.new(|cx| InputState::new(window, cx).step(0.25).min(1.0).max(200.0).default_value(fmt_num(page.line_height)));
        let char_spacing = cx.new(|cx| InputState::new(window, cx).step(0.1).min(0.0).max(20.0).default_value(fmt_num(page.char_spacing)));
        let font_select = cx.new(|cx| SelectState::new(Vec::<FontItem>::new(), None, window, cx));
        let templates = cx.new(|cx| TemplatesView::new(window, cx));
        let style_dialog = cx.new(|cx| StyleDialog::new(window, cx));
        let device = cx.new(|cx| DevicePanel::new(device, window, cx));
        let zoom_slider = cx.new(|_| SliderState::new().min(0.0).max(100.0).step(0.5).default_value(50.0));
        let gallery = templates_ctl::Gallery::new(window, cx);

        let dev_pump = Self::device_events(device_events, window, cx);
        let autosave = Self::autosave(cx);
        // List the library, load the fonts in use, and watch the folders.
        cx.defer_in(window, |this, window, cx| {
            let pref = cx.global::<AppState>().settings.ui.theme;
            ribbon::apply_theme(pref, Some(window), cx);
            this.apply_library(cx.global::<AppState>().fonts.clone(), window, cx);
            this.watch_library(window, cx);
            this.watch_templates(window, cx);
        });
        let mut app = Self {
            tab: 0,
            fonts,
            doc,
            device,
            templates,
            show_pane: false,
            backstage: None,
            ribbon_collapsed: false,
            font_size,
            line_height,
            char_spacing,
            font_select,
            format_shown: None,
            library_scan: Task::ready(()),
            font_scan: Task::ready(()),
            font_reload: Task::ready(()),
            library_write: Task::ready(()),
            style_dialog,
            backstage_focus: cx.focus_handle(),
            file: restored_file,
            doc_name: restored_name,
            zoom_slider,
            win_title: String::new(),
            resume: Default::default(),
            writing: None,
            sheet_change: None,
            pane_mode: PaneMode::Device,
            tune_fix_open: false,
            find_bar,
            find_open: false,
            nav,
            nav_open: false,
            library_watch: None,
            template_watch: None,
            gallery,
            _device_events: dev_pump,
            _autosave: autosave,
            _subs: Vec::new(),
        };
        app._subs = app.subscriptions(window, cx);
        app
    }

    fn subscriptions(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        let mut subs = vec![
            cx.observe_global::<AppState>(|_, cx| cx.notify()),
            cx.observe_in(&self.doc, window, |this, _, window, cx| {
                this.sync_zoom_slider(window, cx);
                this.sync_format_boxes(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&self.zoom_slider, window, |this, _s, ev: &SliderEvent, _w, cx| {
                if let SliderEvent::Change(v) = ev {
                    let z = chrome::slider_to_zoom(v.start()) / 100.0 * doc_view::ZOOM_100;
                    this.doc.update(cx, |d, cx| d.set_zoom(z, cx));
                }
            }),
            cx.observe(&self.device, |_, _, cx| cx.notify()),
            cx.subscribe_in(&self.doc, window, |this, _doc, ev: &doc_view::DocViewEvent, window, cx| match ev {
                doc_view::DocViewEvent::DefaultFont(id) => this.set_role(*id, fonts_ctl::Role::Main, window, cx),
            }),
            cx.subscribe_in(&self.gallery.search, window, |_this, _s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        subs.extend(self.formatting_subscriptions(window, cx));
        subs.extend([
            cx.subscribe(&self.find_bar, |this, _b, ev: &crate::find_bar::FindBarEvent, cx| match ev {
                crate::find_bar::FindBarEvent::Close => {
                    this.find_open = false;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&self.nav, window, |this, _p, ev: &crate::nav_pane::NavPaneEvent, window, cx| match ev {
                crate::nav_pane::NavPaneEvent::Close => this.close_nav(window, cx),
            }),
            cx.subscribe_in(&self.templates, window, |this, _v, ev: &TemplateEvent, window, cx| match ev {
                TemplateEvent::Apply(name) => {
                    this.apply_template(Some(name.clone()), cx);
                    this.close_backstage(window, cx);
                }
            }),
            cx.observe_window_appearance(window, |_this, window, cx| {
                let pref = cx.global::<AppState>().settings.ui.theme;
                if pref == ThemePreference::System {
                    ribbon::apply_theme(pref, Some(window), cx);
                    cx.notify();
                }
            }),
        ]);
        subs
    }

    /// 替换: show the bar and focus its search box (查找 opens the 导航 pane instead).
    pub(crate) fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.backstage.is_some() {
            return;
        }
        self.find_open = true;
        self.find_bar.update(cx, |b, cx| b.open(replace, window, cx));
        cx.notify();
    }

    pub(crate) fn nav_open(&self) -> bool {
        self.nav_open
    }
    /// Matches the 搜索 tab lists (autotest).
    pub(crate) fn nav_hit_count(&self, cx: &App) -> usize {
        self.nav.read(cx).hit_count(cx)
    }
    pub(crate) fn close_nav(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_open = false;
        self.focus_doc(window, cx);
        cx.notify();
    }

    /// 导航 pane on `tab` (Ctrl+F: 搜索; the status bar's 缺字: 缺字).
    pub(crate) fn open_nav(&mut self, tab: crate::nav_pane::NavTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.backstage.is_some() {
            return;
        }
        self.nav_open = true;
        self.nav.update(cx, |p, cx| p.open(tab, window, cx));
        cx.notify();
    }

    pub fn focus_doc(&self, window: &mut Window, cx: &mut App) {
        let focus = self.doc.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Apply a settings change and persist it; the editor re-lays out via its global observer.
    fn edit_settings(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AppState)) {
        let st = cx.global_mut::<AppState>();
        f(st);
        st.save_settings();
    }

    /// 界面外观: save the choice and apply it at once (跟随系统 resolves the OS appearance).
    pub(crate) fn set_theme_pref(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| st.settings.ui.theme = pref);
        crate::ribbon::apply_theme(pref, Some(window), cx);
        cx.notify();
    }

    /// Use template `name` for the page (`None`: blank page, current paper kept).
    pub fn apply_template(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.edit_settings(cx, |st| match name.as_deref().and_then(|n| st.templates.get(n)).cloned() {
            Some(t) => t.apply_to(&mut st.settings.page),
            None => st.settings.page.template = None,
        });
    }

    /// Paper size / orientation / margin changes make the page a blank (template-less) page.
    fn edit_page(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut penkaku_core::config::PageSettings)) {
        self.edit_settings(cx, |st| {
            st.settings.page.template = None;
            f(&mut st.settings.page);
        });
    }
}

impl Render for PenKakuApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (bg, fg, border) = (theme.background, theme.foreground, theme.border);
        let c = ribbon::chrome(cx);
        let title = self.doc_title();
        if title != self.win_title {
            window.set_window_title(&title);
            self.win_title = title;
        }
        let title_bar = self.title_bar(window, cx);
        let body = if let Some(stage) = self.backstage {
            self.render_backstage(stage, cx)
        } else {
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .bg(c.strip_bg)
                        .child(self.tab_strip(cx))
                        .when(!self.ribbon_collapsed, |el| {
                            el.child(
                                div().w_full().px_2().pb_1p5().child(
                                    div()
                                        .w_full()
                                        .h(px(RIBBON_H))
                                        .py_1()
                                        .rounded_lg()
                                        .bg(c.card_bg)
                                        .border_1()
                                        .border_color(border.opacity(0.7))
                                        .shadow_xs()
                                        .overflow_hidden()
                                        .child(self.ribbon_body(cx)),
                                ),
                            )
                        })
                        .when(self.ribbon_collapsed, |el| el.pb_1()),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .border_t_1()
                        .border_color(border.opacity(0.6))
                        .when(self.nav_open, |el| el.child(self.nav.clone()))
                        .child(
                            v_flex()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .when(self.find_open, |el| el.child(self.find_bar.clone()))
                                .child(div().flex_1().min_h_0().w_full().child(self.doc.clone())),
                        )
                        .when(self.show_pane, |el| el.child(self.task_pane(cx))),
                )
                .child(self.status_bar(cx))
                .into_any_element()
        };
        let root = v_flex()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .on_action(cx.listener(|t, _: &doc_view::Save, w, cx| t.save_doc(false, w, cx)))
            .map(|el| self.menu_actions(el, cx))
            .on_action(cx.listener(|t, _: &crate::find_bar::OpenFind, w, cx| t.open_nav(crate::nav_pane::NavTab::Search, w, cx)))
            .on_action(cx.listener(|t, _: &crate::find_bar::OpenReplace, w, cx| t.open_find(true, w, cx)))
            .child(title_bar)
            .child(body);
        if cfg!(target_os = "linux") {
            // Client-side decorations: shadow and resize edges (a no-op under a server frame).
            gpui_kit::component::window_border().child(root).into_any_element()
        } else {
            root.into_any_element()
        }
    }
}
