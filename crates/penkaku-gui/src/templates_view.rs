//! 模板管理 (backstage page): template list, an edit form for the selected one, and a live
//! preview of its ruling. Edits stay in a draft until 保存; 应用 makes it the document's page.

use std::path::PathBuf;

use penkaku_core::font::Font;
use penkaku_core::layout::{self, PageBox, PageParams};
use penkaku_template::{Template, TemplateKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState, NumberInput};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

mod import;
mod table;

use crate::doc_view::paint_guides;
use crate::ribbon;
use crate::state::AppState;

pub enum TemplateEvent {
    /// Use this template for the document.
    Apply(String),
}

/// Numeric fields, in form order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum F {
    PaperW,
    PaperH,
    Left,
    Top,
    Right,
    Bottom,
    RowsMin,
    RowsMax,
    Band,
    Columns,
    ColumnGap,
    GridRows,
    GridCols,
    CellW,
    CellH,
    RowGap,
    ColGap,
}

const FIELDS: [F; 17] = [
    F::PaperW,
    F::PaperH,
    F::Left,
    F::Top,
    F::Right,
    F::Bottom,
    F::RowsMin,
    F::RowsMax,
    F::Band,
    F::Columns,
    F::ColumnGap,
    F::GridRows,
    F::GridCols,
    F::CellW,
    F::CellH,
    F::RowGap,
    F::ColGap,
];

pub struct TemplatesView {
    selected: usize,
    draft: Option<Template>,
    /// Name the draft was loaded under (renames replace it).
    original: String,
    name: Entity<InputState>,
    /// New 标签 to add (Enter or 添加).
    tag_input: Entity<InputState>,
    nums: Vec<(F, Entity<InputState>)>,
    /// Per-column widths (栏宽相等 off), one input per possible column.
    col_widths: Vec<Entity<InputState>>,
    /// Table form editing state (selected page and cells).
    tbl: table::TableEdit,
    /// Suppress change events while filling the form.
    loading: bool,
    dirty: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<TemplateEvent> for TemplatesView {}

impl TemplatesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let mut subs = vec![cx.subscribe_in(&name, window, |this, _s, ev: &InputEvent, _w, cx| {
            if matches!(ev, InputEvent::Change) {
                this.read_form(cx);
            }
        })];
        let tag_input = cx.new(|cx| InputState::new(window, cx).placeholder("新标签，回车添加"));
        subs.push(cx.subscribe_in(&tag_input, window, |this, _s, ev: &InputEvent, w, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.add_typed_tag(w, cx);
            }
        }));
        let mut nums = Vec::new();
        for f in FIELDS {
            let st = cx.new(|cx| InputState::new(window, cx).min(0.0).step(if is_count(f) { 1.0 } else { 0.5 }));
            subs.push(cx.subscribe_in(&st, window, |this, _s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.read_form(cx);
                }
            }));
            nums.push((f, st));
        }
        let mut col_widths = Vec::new();
        for _ in 0..MAX_COLUMNS {
            let st = cx.new(|cx| InputState::new(window, cx).min(1.0).step(1.0));
            subs.push(cx.subscribe_in(&st, window, |this, _s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.read_form(cx);
                }
            }));
            col_widths.push(st);
        }
        let mut this = Self { selected: 0, draft: None, original: String::new(), name, tag_input, nums, col_widths, tbl: Default::default(), loading: false, dirty: false, _subs: subs };
        let active = cx.global::<AppState>().settings.page.template.clone();
        let ix = active.and_then(|n| cx.global::<AppState>().templates.templates.iter().position(|t| t.name == n)).unwrap_or(0);
        this.select(ix, window, cx);
        this
    }

    fn input(&self, f: F) -> &Entity<InputState> {
        &self.nums.iter().find(|(k, _)| *k == f).expect("all fields built").1
    }

    pub fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = cx.global::<AppState>().templates.templates.get(ix).cloned() else {
            self.draft = None;
            cx.notify();
            return;
        };
        self.selected = ix;
        self.original = t.name.clone();
        self.reset_table_edit();
        self.loading = true;
        let set = |e: &Entity<InputState>, v: String, window: &mut Window, cx: &mut Context<Self>| e.update(cx, |s, cx| s.set_value(v, window, cx));
        set(&self.name, t.name.clone(), window, cx);
        let (l, top, r, b) = t.margins;
        let mut vals: Vec<(F, f32)> =
            vec![(F::PaperW, t.paper.0), (F::PaperH, t.paper.1), (F::Left, l), (F::Top, top), (F::Right, r), (F::Bottom, b)];
        match t.kind {
            TemplateKind::Blank => {}
            TemplateKind::Ruled { rows_min, rows_max, dual_line, columns, column_gap, .. } => vals.extend([
                (F::RowsMin, rows_min as f32),
                (F::RowsMax, rows_max as f32),
                (F::Band, dual_line.unwrap_or(2.5)),
                (F::Columns, columns as f32),
                (F::ColumnGap, column_gap),
            ]),
            TemplateKind::Grid { rows, cols, cell_w, cell_h, row_gap, col_gap } => vals.extend([
                (F::GridRows, rows as f32),
                (F::GridCols, cols as f32),
                (F::CellW, cell_w),
                (F::CellH, cell_h),
                (F::RowGap, row_gap),
                (F::ColGap, col_gap),
            ]),
            TemplateKind::Table(_) => {}
        }
        for (f, v) in vals {
            let e = self.input(f).clone();
            set(&e, fmt_num(v), window, cx);
        }
        for (i, w) in column_widths_of(&t).into_iter().enumerate() {
            let e = self.col_widths[i].clone();
            set(&e, fmt_num(w), window, cx);
        }
        self.draft = Some(t);
        self.loading = false;
        self.dirty = false;
        cx.notify();
    }

    fn num(&self, f: F, cx: &App) -> Option<f32> {
        self.input(f).read(cx).value().trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0)
    }

    /// Form → draft (invalid fields keep the previous value).
    fn read_form(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(mut t) = self.draft.clone() else { return };
        let n = |f: F, old: f32| self.num(f, cx).unwrap_or(old);
        let name = self.name.read(cx).value().trim().to_string();
        if !name.is_empty() {
            t.name = name;
        }
        t.paper = (n(F::PaperW, t.paper.0).max(20.0), n(F::PaperH, t.paper.1).max(20.0));
        let (l, top, r, b) = t.margins;
        t.margins = (n(F::Left, l), n(F::Top, top), n(F::Right, r), n(F::Bottom, b));
        match &mut t.kind {
            TemplateKind::Blank => {}
            TemplateKind::Ruled { rows_min, rows_max, dual_line, columns, column_gap, column_widths, .. } => {
                *rows_min = n(F::RowsMin, *rows_min as f32).clamp(1.0, 200.0) as u32;
                *rows_max = (n(F::RowsMax, *rows_max as f32).clamp(1.0, 200.0) as u32).max(*rows_min);
                if dual_line.is_some() {
                    *dual_line = Some(n(F::Band, dual_line.unwrap_or(2.5)));
                }
                *columns = n(F::Columns, *columns as f32).clamp(1.0, MAX_COLUMNS as f32) as u32;
                *column_gap = n(F::ColumnGap, *column_gap);
                if !column_widths.is_empty() {
                    let widths: Vec<f32> = (0..*columns as usize)
                        .map(|i| {
                            let old = column_widths.get(i).copied().unwrap_or(10.0);
                            self.col_widths[i].read(cx).value().trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 1.0).unwrap_or(old)
                        })
                        .collect();
                    *column_widths = widths;
                }
            }
            TemplateKind::Grid { rows, cols, cell_w, cell_h, row_gap, col_gap } => {
                *rows = n(F::GridRows, *rows as f32).clamp(1.0, 100.0) as u32;
                *cols = n(F::GridCols, *cols as f32).clamp(1.0, 100.0) as u32;
                *cell_w = n(F::CellW, *cell_w).max(1.0);
                *cell_h = n(F::CellH, *cell_h).max(1.0);
                *row_gap = n(F::RowGap, *row_gap);
                *col_gap = n(F::ColGap, *col_gap);
            }
            TemplateKind::Table(_) => {}
        }
        if matches!(t.kind, TemplateKind::Grid { .. }) {
            t.margins = t.grid_margins();
        }
        if Some(&t) != self.draft.as_ref() {
            self.draft = Some(t);
            self.dirty = true;
            cx.notify();
        }
    }

    fn edit_kind(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut TemplateKind)) {
        if let Some(t) = &mut self.draft {
            f(&mut t.kind);
            self.dirty = true;
            cx.notify();
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.draft.clone() else { return };
        let st = cx.global_mut::<AppState>();
        if let Err(e) = st.templates.check(&t, Some(&self.original)) {
            window.push_notification(Notification::error(e.to_string()), cx);
            return;
        }
        if t.name != self.original {
            st.templates.remove(&self.original);
            if st.settings.page.template.as_deref() == Some(self.original.as_str()) {
                st.settings.page.template = Some(t.name.clone());
            }
        }
        let ix = st.templates.upsert(t.clone());
        // Keep the document's paper in step when the active template changed.
        if st.settings.page.template.as_deref() == Some(t.name.as_str()) {
            t.apply_to(&mut st.settings.page);
            st.save_settings();
        }
        st.save_templates();
        self.selected = ix;
        self.original = t.name.clone();
        self.dirty = false;
        window.push_notification(Notification::success(format!("已保存模板「{}」", t.name)), cx);
        cx.notify();
    }

    fn add(&mut self, t: Template, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global_mut::<AppState>();
        let mut t = t;
        t.name = st.templates.unique_name(&t.name);
        let ix = st.templates.upsert(t);
        st.save_templates();
        self.select(ix, window, cx);
    }

    fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(t) = self.draft.clone() {
            self.add(t, window, cx);
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.original.clone();
        let view = cx.entity();
        window.open_alert_dialog(cx, move |a, _w, _cx| {
            let view = view.clone();
            a.title(format!("确认要删除模板「{name}」吗？")).description("删除后无法恢复。").confirm().ok_text("删除").on_ok(move |_, w, cx| {
                view.update(cx, |v, cx| v.delete_now(w, cx));
                true
            })
        });
    }

    fn delete_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global_mut::<AppState>();
        if st.templates.templates.len() <= 1 {
            return;
        }
        st.templates.remove(&self.original);
        if st.settings.page.template.as_deref() == Some(self.original.as_str()) {
            st.settings.page.template = None;
            st.save_settings();
        }
        st.save_templates();
        let ix = self.selected.min(st.templates.templates.len() - 1);
        self.select(ix, window, cx);
    }

    /// A template is being edited and not saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The list changed on disk: show it again, keeping the selected template when it is still there.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = cx.global::<AppState>().templates.templates.iter().position(|t| t.name == self.original).unwrap_or(0);
        self.select(ix, window, cx);
    }

    /// 导入…: template SVGs, a ZIP of them, an Excel form (.xlsx) or ChiXie3's .cx files.
    pub(crate) fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("导入模板（.svg / .zip / .xlsx / 炽写 .cx）".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let _ = this.update_in(cx, |v, window, cx| v.import_files(paths, window, cx));
        })
        .detach();
    }

    pub fn import_files(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global_mut::<AppState>();
        match st.template_lib.import(&paths) {
            Ok(names) => {
                st.reload_templates();
                if let Some(last) = names.last() {
                    let ix = st.templates.templates.iter().position(|t| &t.name == last).unwrap_or(0);
                    self.select(ix, window, cx);
                }
                let msg = if names.is_empty() { Notification::warning("没有找到模板") } else { Notification::success(format!("已导入 {} 个模板", names.len())) };
                window.push_notification(msg, cx);
            }
            Err(e) => window.push_notification(Notification::error(format!("导入失败：{e}")), cx),
        }
    }

    /// 导出…: the selected template as an SVG (or an Excel form when `xlsx`); 导出全部: a ZIP.
    fn export(&mut self, all: bool, xlsx: bool, window: &mut Window, cx: &mut Context<Self>) {
        let st = cx.global::<AppState>();
        let templates: Vec<Template> = if all { st.templates.templates.clone() } else { st.templates.get(&self.original).cloned().into_iter().collect() };
        let Some(first) = templates.first() else { return };
        let suggested = if all { "模板.zip".to_string() } else { format!("{}.{}", first.name, if xlsx { "xlsx" } else { "svg" }) };
        let rx = cx.prompt_for_new_path(&crate::file_ops::documents_dir(), Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let _ = this.update_in(cx, |_v, window, cx| match cx.global::<AppState>().template_lib.export(&templates, &path) {
                Ok(()) => window.push_notification(Notification::success(format!("已导出到 {}", path.display())), cx),
                Err(e) => window.push_notification(Notification::error(format!("导出失败：{e}")), cx),
            });
        })
        .detach();
    }

    // ---- render ----

    #[inline(never)]
    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (sel_bg, hover, muted) = (theme.accent, theme.secondary, theme.muted_foreground);
        let st = cx.global::<AppState>();
        let active = st.settings.page.template.clone();
        let rows: Vec<AnyElement> = st
            .templates
            .templates
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let icon = kind_icon(&t.kind);
                let is_active = active.as_deref() == Some(t.name.as_str());
                h_flex()
                    .id(("tpl", i))
                    .px_2()
                    .py_1()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(i == self.selected, |el| el.bg(sel_bg))
                    .hover(|s| s.bg(hover))
                    .child(Icon::new(icon).with_size(px(16.)))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(t.name.clone()))
                    .when(is_active, |el| el.child(div().text_xs().text_color(muted).child("使用中")))
                    .on_click(cx.listener(move |v, _: &ClickEvent, w, cx| v.select(i, w, cx)))
                    .into_any_element()
            })
            .collect();
        let can_delete = st.templates.templates.len() > 1;
        let is_table = matches!(self.draft.as_ref().map(|t| &t.kind), Some(TemplateKind::Table(_)));
        v_flex()
            .w(px(220.))
            .flex_none()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(ribbon::small("new-ruled", "新建信纸", IconName::Rows3).on_click(cx.listener(|v, _: &ClickEvent, w, cx| {
                        v.add(Template::ruled("新信纸", (210.0, 297.0), (20.0, 25.0, 20.0, 20.0), 24), w, cx)
                    })))
                    .child(ribbon::small("new-grid", "新建作文格", IconName::Grid3x3).on_click(cx.listener(|v, _: &ClickEvent, w, cx| {
                        v.add(Template::grid("新作文格", (190.0, 255.0), 15.0, 20.0, 20, 20, (8.0, 8.0), (0.0, 2.9)), w, cx)
                    })))
                    .child(ribbon::small("new-blank", "新建空白", IconName::File).on_click(cx.listener(|v, _: &ClickEvent, w, cx| {
                        v.add(Template::blank("新空白页", (210.0, 297.0)), w, cx)
                    })))
                    .child(ribbon::small("new-table", "新建表格", IconName::LayoutGrid).on_click(cx.listener(|v, _: &ClickEvent, w, cx| {
                        v.add(Template::table("新表格", (210.0, 297.0)), w, cx)
                    }))),
            )
            .child(v_flex().id("tpl-list").gap_0p5().max_h(px(360.)).overflow_y_scroll().children(rows))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(ribbon::small("dup", "复制", IconName::Copy).on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.duplicate(w, cx))))
                    .child(
                        ribbon::small("del", "删除", IconName::Trash)
                            .disabled(!can_delete)
                            .on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.delete(w, cx))),
                    )
                    .child(ribbon::small("imp", "导入…", IconName::Import).on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.import(w, cx))))
                    .child(ribbon::small("exp", "导出…", IconName::FileDown).disabled(self.dirty).tooltip("先保存再导出").on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.export(false, false, w, cx))))
                    .when(is_table, |el| {
                        el.child(ribbon::small("exp-x", "导出 Excel…", IconName::FileDown).disabled(self.dirty).on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.export(false, true, w, cx))))
                    })
                    .child(ribbon::small("exp-all", "导出全部…", IconName::Download).on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.export(true, false, w, cx)))),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.draft.clone() else { return div().into_any_element() };
        let muted = cx.theme().muted_foreground;
        let field = |label: &'static str, f: F, suffix: &'static str| {
            h_flex()
                .gap_2()
                .child(div().w(px(72.)).text_sm().text_color(muted).child(label))
                .child(div().w(px(132.)).child(NumberInput::new(self.input(f)).small().suffix(suffix)))
        };
        let section = |title: &'static str| div().pt_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(title);
        let mut col = v_flex()
            .gap_1p5()
            .child(h_flex().gap_2().child(div().w(px(72.)).text_sm().text_color(muted).child("模板名称")).child(div().w(px(340.)).child(Input::new(&self.name).small())))
            .child(div().text_xs().text_color(muted).child(format!("类型：{}", t.kind_label())))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(div().w(px(72.)).text_sm().text_color(muted).child("标签"))
                    // This template's tags (click to remove), then the box for a new one, then
                    // tags other templates use (click to add).
                    .children(t.tags.iter().enumerate().map(|(i, tag)| {
                        let tag = tag.clone();
                        Button::new(("tpl-tag", i)).xsmall().primary().label(format!("{tag} ×")).tooltip("移除标签").on_click(cx.listener(move |v, _: &ClickEvent, _w, cx| v.toggle_tag(&tag, cx)))
                    }))
                    .child(div().w(px(132.)).child(Input::new(&self.tag_input).small()))
                    .child(Button::new("tpl-tag-add").xsmall().outline().label("添加").on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.add_typed_tag(w, cx))))
                    .children(crate::app::templates_ctl::all_tags(cx).into_iter().filter(|x| !t.tags.contains(x)).enumerate().map(|(i, tag)| {
                        Button::new(("tpl-tag-more", i)).xsmall().ghost().label(format!("+ {tag}")).on_click(cx.listener(move |v, _: &ClickEvent, _w, cx| v.toggle_tag(&tag, cx)))
                    }))
                    .child(Checkbox::new("tpl-fav").small().label("收藏").checked(t.favourite).on_click(cx.listener(|v, on: &bool, _w, cx| {
                        let on = *on;
                        if let Some(t) = &mut v.draft {
                            t.favourite = on;
                            v.dirty = true;
                            cx.notify();
                        }
                    }))),
            )
            .child(section("纸张"))
            .child(h_flex().gap_3().child(field("宽", F::PaperW, "mm")).child(field("高", F::PaperH, "mm")))
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(72.)))
                    .child(Button::new("q-a4").xsmall().outline().label("A4").on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.set_paper(210.0, 297.0, w, cx))))
                    .child(Button::new("q-b5").xsmall().outline().label("B5").on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.set_paper(176.0, 250.0, w, cx))))
                    .child(Button::new("q-a5").xsmall().outline().label("A5").on_click(cx.listener(|v, _: &ClickEvent, w, cx| v.set_paper(148.0, 210.0, w, cx))))
                    .child(Button::new("q-swap").xsmall().ghost().label("横竖互换").on_click(cx.listener(|v, _: &ClickEvent, w, cx| {
                        if let Some(t) = &v.draft {
                            let (pw, ph) = t.paper;
                            v.set_paper(ph, pw, w, cx);
                        }
                    }))),
            );
        match t.kind {
            TemplateKind::Blank | TemplateKind::Ruled { .. } => {
                col = col
                    .child(section("页边距"))
                    .child(h_flex().gap_3().child(field("上", F::Top, "mm")).child(field("下", F::Bottom, "mm")))
                    .child(h_flex().gap_3().child(field("左", F::Left, "mm")).child(field("右", F::Right, "mm")));
            }
            TemplateKind::Grid { .. } => {
                col = col.child(section("位置")).child(h_flex().gap_3().child(field("左边距", F::Left, "mm")).child(field("上边距", F::Top, "mm")));
            }
            // A table form's frame is its tables.
            TemplateKind::Table(_) => {}
        }
        match t.kind {
            TemplateKind::Blank => col = col.child(div().pt_2().text_xs().text_color(muted).child("空白页：行距在「开始 › 段落」中设置。")),
            TemplateKind::Ruled { rows_min, rows_max, dual_line, dashed, columns, divider, ref column_widths, write_upper, .. } => {
                let equal = column_widths.is_empty();
                let random = rows_max > rows_min;
                col = col
                    .child(section("行"))
                    .child(
                        h_flex().gap_2().child(div().w(px(72.))).child(
                            TabBar::new("rows-mode")
                                .small()
                                .segmented()
                                .selected_index(if random { 1 } else { 0 })
                                .children([Tab::new().label("固定行数"), Tab::new().label("随机行数")])
                                .on_click(cx.listener(move |v, ix: &usize, w, cx| v.set_random_rows(*ix == 1, w, cx))),
                        ),
                    )
                    .child(if random {
                        h_flex().gap_3().child(field("最少", F::RowsMin, "行")).child(field("最多", F::RowsMax, "行"))
                    } else {
                        h_flex().child(field("行数", F::RowsMin, "行"))
                    })
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().w(px(72.)))
                            .child(Checkbox::new("dual").small().label("双线模式").checked(dual_line.is_some()).on_click(cx.listener(
                                |v, on: &bool, _w, cx| {
                                    let on = *on;
                                    v.edit_kind(cx, |k| {
                                        if let TemplateKind::Ruled { dual_line, .. } = k {
                                            *dual_line = on.then_some(2.5);
                                        }
                                    })
                                },
                            )))
                            .child(Checkbox::new("dashed").small().label("虚线分隔").checked(dashed).on_click(cx.listener(|v, on: &bool, _w, cx| {
                                let on = *on;
                                v.edit_kind(cx, |k| {
                                    if let TemplateKind::Ruled { dashed, .. } = k {
                                        *dashed = on;
                                    }
                                })
                            }))),
                    )
                    .when(dual_line.is_some(), |el| {
                        el.child(field("上线高度", F::Band, "mm")).child(h_flex().gap_2().child(div().w(px(72.))).child(
                            Checkbox::new("upper").small().label("文字写在上侧行").checked(write_upper).on_click(cx.listener(|v, on: &bool, _w, cx| {
                                let on = *on;
                                v.edit_kind(cx, |k| {
                                    if let TemplateKind::Ruled { write_upper, .. } = k {
                                        *write_upper = on;
                                    }
                                })
                            })),
                        ))
                    })
                    .child(section("分栏"))
                    .child(h_flex().gap_3().child(field("栏数", F::Columns, "栏")).child(field("栏间距", F::ColumnGap, "mm")))
                    .when(columns > 1, |el| {
                        el.child(
                            h_flex()
                                .gap_3()
                                .child(div().w(px(72.)))
                                .child(Checkbox::new("divider").small().label("分隔线").checked(divider).on_click(cx.listener(|v, on: &bool, _w, cx| {
                                    let on = *on;
                                    v.edit_kind(cx, |k| {
                                        if let TemplateKind::Ruled { divider, .. } = k {
                                            *divider = on;
                                        }
                                    })
                                })))
                                .child(Checkbox::new("equal").small().label("栏宽相等").checked(equal).on_click(cx.listener(|v, on: &bool, w, cx| v.set_equal_columns(*on, w, cx)))),
                        )
                        .when(!equal, |el| {
                            el.child(h_flex().gap_1().flex_wrap().child(div().w(px(72.)).text_sm().text_color(muted).child("各栏宽度")).children(
                                self.col_widths.iter().take(columns as usize).map(|e| div().w(px(96.)).child(NumberInput::new(e).small().suffix("mm"))),
                            ))
                        })
                    });
            }
            TemplateKind::Grid { .. } => {
                col = col
                    .child(section("格子"))
                    .child(h_flex().gap_3().child(field("行数", F::GridRows, "行")).child(field("列数", F::GridCols, "列")))
                    .child(h_flex().gap_3().child(field("格宽", F::CellW, "mm")).child(field("格高", F::CellH, "mm")))
                    .child(h_flex().gap_3().child(field("行间距", F::RowGap, "mm")).child(field("列间距", F::ColGap, "mm")));
            }
            TemplateKind::Table(_) => col = col.child(self.table_panel(cx)),
        }
        col.child(
            h_flex()
                .pt_3()
                .gap_2()
                .child(Button::new("tpl-save").small().primary().label(if self.dirty { "保存 *" } else { "保存" }).on_click(cx.listener(
                    |v, _: &ClickEvent, w, cx| v.save(w, cx),
                )))
                .child(Button::new("tpl-apply").small().label("应用到文档").disabled(self.dirty).tooltip("先保存再应用").on_click(cx.listener(
                    |v, _: &ClickEvent, _w, cx| {
                        let name = v.original.clone();
                        cx.emit(TemplateEvent::Apply(name));
                    },
                ))),
        )
        .into_any_element()
    }

    fn toggle_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        if let Some(t) = &mut self.draft {
            match t.tags.iter().position(|x| x == tag) {
                Some(i) => {
                    t.tags.remove(i);
                }
                None => t.tags.push(tag.to_string()),
            }
            self.dirty = true;
            cx.notify();
        }
    }

    /// Add the tag typed in the box (trimmed; nothing if empty or already there) and clear it.
    fn add_typed_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tag = self.tag_input.read(cx).value().trim().to_string();
        if !tag.is_empty() && self.draft.as_ref().is_some_and(|t| !t.tags.contains(&tag)) {
            self.toggle_tag(&tag, cx);
        }
        self.tag_input.update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn set_paper(&mut self, w: f32, h: f32, window: &mut Window, cx: &mut Context<Self>) {
        for (f, v) in [(F::PaperW, w), (F::PaperH, h)] {
            let e = self.input(f).clone();
            e.update(cx, |s, cx| s.set_value(fmt_num(v), window, cx));
        }
        self.read_form(cx);
    }

    /// 栏宽相等 on: drop the widths; off: start from the equal split.
    fn set_equal_columns(&mut self, equal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.draft.clone() else { return };
        let widths = if equal { Vec::new() } else { column_widths_of(&t) };
        for (i, w) in widths.iter().enumerate() {
            let e = self.col_widths[i].clone();
            e.update(cx, |s, cx| s.set_value(fmt_num(*w), window, cx));
        }
        self.edit_kind(cx, |k| {
            if let TemplateKind::Ruled { column_widths, .. } = k {
                *column_widths = widths;
            }
        });
    }

    fn set_random_rows(&mut self, random: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Template { kind: TemplateKind::Ruled { rows_min, .. }, .. }) = self.draft.clone() else { return };
        let max = if random { rows_min + 4 } else { rows_min };
        let e = self.input(F::RowsMax).clone();
        e.update(cx, |s, cx| s.set_value(fmt_num(max as f32), window, cx));
        self.edit_kind(cx, |k| {
            if let TemplateKind::Ruled { rows_max, .. } = k {
                *rows_max = max;
            }
        });
    }
}

const MAX_COLUMNS: usize = 6;

/// Each column's width (mm) as laid out: the custom widths, or the equal split.
fn column_widths_of(t: &Template) -> Vec<f32> {
    match &t.kind {
        TemplateKind::Ruled { columns, column_gap, column_widths, .. } => {
            let n = (*columns as usize).clamp(1, MAX_COLUMNS);
            if column_widths.len() == n {
                return column_widths.clone();
            }
            let (l, _, r, _) = t.margins;
            let room = (t.paper.0 - l - r - column_gap * (n - 1) as f32).max(n as f32);
            vec![(room / n as f32 * 10.0).round() / 10.0; n]
        }
        _ => Vec::new(),
    }
}

fn is_count(f: F) -> bool {
    matches!(f, F::RowsMin | F::RowsMax | F::Columns | F::GridRows | F::GridCols)
}

pub fn kind_icon(k: &TemplateKind) -> IconName {
    match k {
        TemplateKind::Blank => IconName::File,
        TemplateKind::Ruled { .. } => IconName::Rows3,
        TemplateKind::Grid { .. } => IconName::Grid3x3,
        TemplateKind::Table(_) => IconName::LayoutGrid,
    }
}

fn fmt_num(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Paper + ruling of `t`, fitted into the element (used by the manager and the gallery).
pub fn preview(t: Option<Template>, paper_color: Hsla, border: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _cx| {
            let Some(t) = &t else { return };
            let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let zoom = (bw / t.paper.0).min(bh / t.paper.1) * 0.96;
            let (pw, ph) = (t.paper.0 * zoom, t.paper.1 * zoom);
            let o = bounds.origin + point(px((bw - pw) / 2.0), px((bh - ph) / 2.0));
            window.paint_quad(fill(Bounds::new(o, size(px(pw), px(ph))), paper_color));
            window.paint_quad(outline(Bounds::new(o, size(px(pw), px(ph))), border, BorderStyle::Solid));
            let (l, top, r, b) = t.margins;
            let params = PageParams {
                page: Some(PageBox { width: (t.paper.0 - l - r).max(1.0), height: (t.paper.1 - top - b).max(1.0) }),
                ruling: t.ruling(),
                ..Default::default()
            };
            let doc = layout::layout_ids(&[], &[], &Font::default(), &params);
            let to_px = |x: f32, y: f32| o + point(px((l + x) * zoom), px((top - y) * zoom));
            if let Some(p) = doc.pages.first() {
                paint_guides(window, &p.guides, to_px, zoom);
            }
            if p_is_blank(t) {
                let m = Bounds::from_corners(o + point(px(l * zoom), px(top * zoom)), o + point(px(pw - r * zoom), px(ph - b * zoom)));
                window.paint_quad(outline(m, border.opacity(0.6), BorderStyle::Dashed));
            }
        },
    )
    .size_full()
}

fn p_is_blank(t: &Template) -> bool {
    matches!(t.kind, TemplateKind::Blank)
}

impl Render for TemplatesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (desk, border) = (theme.muted, theme.border);
        h_flex()
            .id("templates-page")
            .size_full()
            .gap_4()
            .items_start()
            .overflow_x_scroll()
            .child(self.list(cx))
            .child(div().w(px(440.)).flex_none().child(self.form(cx)))
            .child(div().flex_1().min_w(px(200.)).h(px(520.)).rounded_md().bg(desk).p_3().child(
                if matches!(self.draft.as_ref().map(|t| &t.kind), Some(TemplateKind::Table(_))) {
                    self.table_canvas(cx)
                } else {
                    preview(self.draft.clone(), gpui_kit::white(), border).into_any_element()
                },
            ))
    }
}
