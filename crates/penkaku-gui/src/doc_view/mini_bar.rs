//! Word's floating mini toolbar: hovering the selected text shows 字体 / 字号 / A+ A− / 下划线 /
//! 倾斜 / 清除格式 just above the selection; it stays while the pointer is on it or its menus.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{DocView, GAP, Geom, ToggleUnderline, TiltRight, ClearFormat, ToggleTitle, page_cols};
use crate::state::AppState;

/// Room the bar needs above the line, px.
const BAR_H: f32 = 40.0;
/// Rough width of the bar, px; used only to choose which side to grow toward.
const BAR_W: f32 = 360.0;

/// 字号 choices (ChiXie3 units, 100 = 20 pt).
pub(crate) const SIZES: [f32; 10] = [50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0, 120.0, 140.0, 160.0];

impl DocView {
    /// Hovering the selected text opens the bar; leaving it does not close the bar (so the
    /// pointer can travel to it and click); collapsing the selection closes it in `after_move`.
    pub(super) fn track_hover(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) {
        if self.mini_open || self.doc.selection().is_empty() {
            return;
        }
        let sel = self.doc.selection();
        if self.char_at_point(p).is_some_and(|i| sel.contains(&i)) {
            self.mini_open = true;
            cx.notify();
        }
    }

    pub fn mini_open(&self) -> bool {
        self.mini_open
    }
    /// Show (or hide) the bar without hovering (autotest).
    pub fn set_mini_open(&mut self, on: bool, cx: &mut Context<Self>) {
        self.mini_open = on;
        cx.notify();
    }

    /// Where the bar goes, in window coordinates: above the selection's first line, or below it
    /// when there is no room above inside the document viewport. Returns `None` when the line
    /// has scrolled out of the viewport. Also chooses the horizontal growth direction so a
    /// selection near the right edge does not push the bar into the side pane.
    fn mini_bar_anchor(&self, cx: &App) -> Option<(Point<Pixels>, bool, bool)> {
        let vp = self.scroll.bounds();
        if vp.size.width <= px(0.) || vp.size.height <= px(0.) {
            return None;
        }
        // Build geometry from the current scroll offset; the painted `geom` lags one frame
        // behind while scrolling.
        let st = cx.global::<AppState>();
        let page = &st.settings.page;
        let pages = self.layout.pages.len().max(1);
        let cols = page_cols(f32::from(vp.size.width), page.paper.0 * self.zoom, pages, st.settings.ui.double_page);
        let rows = pages.div_ceil(cols);
        let total_h = GAP + rows as f32 * (page.paper.1 * self.zoom + GAP);
        let total_w = cols as f32 * page.paper.0 * self.zoom + (cols + 1) as f32 * GAP;
        let content_w = f32::from(vp.size.width).max(total_w);
        let bounds = Bounds::new(vp.origin + self.scroll.offset(), size(px(content_w), px(total_h)));
        let g = Geom::new(bounds, page, self.zoom, cols);
        let sel = self.doc.selection();
        let b = self.layout.boxes.get(sel.start)?;
        let l = self.layout.lines.get(b.line)?;
        let top = g.screen(b.page, b.x0, l.top);
        let bottom = g.screen(b.page, b.x0, l.bottom);
        // The selected line is no longer visible in the document pane: hide the bar rather than
        // letting it follow the selection over the ribbon / status bar / side pane.
        if bottom.y <= vp.top() || top.y >= vp.bottom() {
            return None;
        }
        let need = px(BAR_H);
        let fits_above = top.y - need >= vp.top();
        let fits_below = bottom.y + need <= vp.bottom();
        let (below, y) = if fits_above {
            (false, top.y)
        } else if fits_below {
            (true, bottom.y)
        } else if top.y - vp.top() >= vp.bottom() - bottom.y {
            (false, top.y.max(vp.top() + need))
        } else {
            (true, bottom.y.min(vp.bottom() - need))
        };
        let x = top.x.clamp(vp.left() + px(4.), vp.right() - px(4.));
        let right_anchor = x + px(BAR_W) > vp.right();
        Some((point(x, y), below, right_anchor))
    }

    /// The bar, once the selection is hovered. It stays (the bar and its menus occlude the page)
    /// until the pointer moves over the page off the selection.
    pub(super) fn mini_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.doc.selection().is_empty() || self.selecting || !self.mini_open {
            return None;
        }
        let (at, below, right_anchor) = self.mini_bar_anchor(cx)?;
        let theme = cx.theme();
        let (bg, border) = (theme.popover, theme.border);
        let fs = self.format_state(cx);
        let entity = cx.entity();
        let font_label = match &fs.font {
            Some(Some(name)) => name.clone(),
            Some(None) => "文档字体".to_string(),
            None => "（混合）".to_string(),
        };
        let size_label = fs.size.map_or("字号".to_string(), crate::app::fmt_num);
        let e = entity.clone();
        let font_btn = Button::new("mini-font").xsmall().ghost().label(font_label).dropdown_caret(true).dropdown_menu(move |m, _w, cx| {
            let st = cx.global::<AppState>();
            let main = st.active_font.as_ref().map(|f| f.name.clone());
            let fonts = st.fonts.list();
            let e0 = e.clone();
            let m = m.item(PopupMenuItem::new("文档字体（默认）").on_click(move |_, _w, cx| e0.update(cx, |d, cx| d.set_run_font(None, cx))));
            fonts.iter().fold(m, |m, f| {
                let e = e.clone();
                let name = (main.as_deref() != Some(f.name.as_str())).then(|| f.name.clone());
                m.item(PopupMenuItem::new(f.name.clone()).on_click(move |_, _w, cx| e.update(cx, |d, cx| d.set_run_font(name.clone(), cx))))
            })
        });
        let e = entity.clone();
        let size_btn = Button::new("mini-size").xsmall().ghost().label(size_label).dropdown_caret(true).dropdown_menu(move |m, _w, _cx| {
            SIZES.iter().fold(m, |m, &s| {
                let e = e.clone();
                m.item(PopupMenuItem::new(crate::app::fmt_num(s)).on_click(move |_, _w, cx| e.update(cx, |d, cx| d.set_run_size(s, cx))))
            })
        });
        let bump = |id: &'static str, label: &'static str, tip: &'static str, delta: f32| {
            let e = entity.clone();
            Button::new(id).xsmall().ghost().label(label).tooltip(tip).on_click(move |_: &ClickEvent, _w, cx| e.update(cx, |d, cx| d.bump_run_size(delta, cx)))
        };
        let act = |id: &'static str, icon: IconName, tip: &'static str, on: bool, a: fn() -> Box<dyn Action>| {
            Button::new(id).xsmall().ghost().selected(on).icon(Icon::new(icon)).tooltip(tip).on_click(move |_: &ClickEvent, w, cx| w.dispatch_action(a(), cx))
        };
        let bar = h_flex()
            .id("mini-bar")
            .gap_0p5()
            .p_0p5()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(bg)
            .shadow_md()
            .child(font_btn)
            .child(size_btn)
            .child(bump("mini-bigger", "A+", "增大字号", 10.0))
            .child(bump("mini-smaller", "A−", "缩小字号", -10.0))
            .child(act("mini-title", IconName::Heading, "标题 (Ctrl+B)", fs.title, || Box::new(ToggleTitle)))
            .child(act("mini-tilt", IconName::Italic, "倾斜 (Ctrl+I)", fs.tilt_right, || Box::new(TiltRight)))
            .child(act("mini-underline", IconName::Underline, "下划线 (Ctrl+U)", fs.underline, || Box::new(ToggleUnderline)))
            .child(act("mini-clear", IconName::RemoveFormatting, "清除格式", false, || Box::new(ClearFormat)));
        let wrap = div().id("mini-bar-wrap").occlude().map(|el| if below { el.pt_1() } else { el.pb_1() }).child(bar);
        let corner = match (below, right_anchor) {
            (true, false) => Anchor::TopLeft,
            (true, true) => Anchor::TopRight,
            (false, false) => Anchor::BottomLeft,
            (false, true) => Anchor::BottomRight,
        };
        Some(anchored().position(at).anchor(corner).snap_to_window().child(wrap).into_any_element())
    }
}
