//! Window title, tab strip, status and zoom controls, and the right-hand task pane.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{PenKakuApp, Stage, TABS, ribbon_tabs};
use crate::state::AppState;
use crate::{doc_view, ribbon};

/// The task pane's two mutually exclusive views (segmented switch in its header).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneMode {
    Device,
    Tune,
}

impl PenKakuApp {
    /// Document name shown in the title bar and the taskbar (Word: "文档1 - Word").
    pub(super) fn doc_title(&self) -> String {
        let name = self
            .doc_name
            .clone()
            .or_else(|| self.file.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "文档1".into());
        format!("{name} - PenKaku")
    }

    /// Word's caption: app mark + quick access toolbar on the left, the document name centred,
    /// window controls on the right. The whole bar drags the window.
    #[inline(never)]
    pub(super) fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = ribbon::chrome(cx);
        let act = |a: Box<dyn Action>| ribbon_tabs::editor_action(self.doc.clone(), a);
        let in_backstage = self.backstage.is_some();
        let qat = h_flex()
            .gap_0p5()
            // Word for Mac shows no app mark next to the traffic lights.
            .when(!cfg!(target_os = "macos"), |el| el.child(
                div()
                    .size(px(20.))
                    .mr_2()
                    .rounded_sm()
                    .bg(c.title_fg)
                    .text_color(c.title_bg)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("書"),
            ))
            .when(!in_backstage, |el| {
                el.child(
                    ribbon::title_btn("qat-save", IconName::Save, format!("保存 ({})", ribbon::shortcut("S")), &c)
                        .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.save_doc(false, w, cx))),
                )
                .child(ribbon::title_btn("qat-undo", IconName::Undo2, format!("撤销 ({})", ribbon::shortcut("Z")), &c).on_click(act(Box::new(doc_view::Undo))))
                .child(ribbon::title_btn("qat-redo", IconName::Redo2, format!("重做 ({})", ribbon::redo_shortcut()), &c).on_click(act(Box::new(doc_view::Redo))))
            });
        let content = h_flex()
            .id("title-content")
            .relative()
            .flex_1()
            .h_full()
            .pl_2()
            // Centred like Word, independent of the side widths.
            .child(div().absolute().inset_0().flex().items_center().justify_center().text_sm().child(self.doc_title()))
            .child(qat)
            .child(div().flex_1())
            .when(!in_backstage, |el| el.child(self.device_capsule(&c, cx)));
        if cfg!(target_os = "windows") {
            // Our own buttons; the OS handles drag, snap and the buttons through hit-test areas.
            h_flex()
                .id("title-bar")
                .w_full()
                .h(px(ribbon::TITLE_H))
                .flex_shrink_0()
                .bg(c.title_bg)
                .text_color(c.title_fg)
                .child(content.window_control_area(WindowControlArea::Drag))
                .child(ribbon::window_controls(window, &c))
                .into_any_element()
        } else {
            // macOS: room for the system traffic lights on the left. Linux: gpui-component draws
            // the window buttons (only under client-side decorations). Both drag by mouse-move.
            TitleBar::new()
                .h(px(ribbon::TITLE_H))
                .bg(c.title_bg)
                .text_color(c.title_fg)
                .border_color(cx.theme().border.opacity(0.6))
                .child(content)
                .into_any_element()
        }
    }

    /// Title bar device pill (● 模拟设备 · 空闲 / ○ 未连接设备): opens the 设备控制 pane.
    fn device_capsule(&self, c: &ribbon::Chrome, cx: &mut Context<Self>) -> AnyElement {
        let dev = self.device.read(cx);
        let state = dev.status.as_ref().map(|s| crate::device::state_zh(&s.state));
        let alarm = state == Some("报警");
        let (dot, text) = match (&dev.connected, dev.job) {
            (None, _) => (c.title_fg.opacity(0.5), "未连接设备".to_string()),
            (Some(_), _) if alarm => (gpui_kit::hsla(38. / 360., 0.95, 0.55, 1.), "设备报警 · 需解锁".to_string()),
            (Some(p), Some(j)) => (gpui_kit::hsla(200. / 360., 0.9, 0.7, 1.), format!("{p} · 书写 {:.0}%", j.percent())),
            (Some(p), None) => (gpui_kit::hsla(140. / 360., 0.65, 0.55, 1.), format!("{p} · {}", state.unwrap_or("已连接"))),
        };
        let hover = c.title_hover;
        div()
            .id("title-device")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .h(px(24.))
            .mr_2()
            .px_2p5()
            .gap_1p5()
            .flex()
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(c.title_fg.opacity(0.35))
            .text_xs()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("打开设备控制面板").build(w, cx))
            .child(div().size(px(7.)).rounded_full().bg(dot))
            .child(text)
            .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                t.show_device_pane();
                cx.notify();
            }))
            .into_any_element()
    }

    /// Open the task pane on its 设备控制 view.
    pub(crate) fn show_device_pane(&mut self) {
        (self.show_pane, self.pane_mode) = (true, PaneMode::Device);
    }

    /// 文件 + tab titles + collapse chevron, on the light strip above the ribbon card.
    #[inline(never)]
    pub(super) fn tab_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .h(px(34.))
            .px_2()
            .gap_0p5()
            .items_end()
            .child(ribbon::file_tab(cx).mr_1().on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_backstage(Stage::New, w, cx))))
            .children(TABS.iter().enumerate().map(|(i, label)| {
                ribbon::tab_item(i, label, i == self.tab, cx).on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                    t.tab = i;
                    t.ribbon_collapsed = false;
                    cx.notify();
                }))
            }))
            .child(div().flex_1())
            .child(
                ribbon::icon_btn(
                    "collapse",
                    if self.ribbon_collapsed { IconName::ChevronDown } else { IconName::ChevronUp },
                    if self.ribbon_collapsed { "展开功能区" } else { "折叠功能区" },
                )
                .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                    t.ribbon_collapsed = !t.ribbon_collapsed;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = cx.global::<AppState>();
        let font = st.active_font.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| "未选择字体".into());
        let template = st.settings.page.template.clone().unwrap_or_else(|| "空白页".into());
        let d = self.doc.read(cx);
        let layout = d.document();
        let pages = layout.pages.len().max(1);
        let words = d.doc().chars().iter().filter(|c| !c.is_whitespace()).count();
        let missing = layout.missing.len();
        let punct_issues = layout.punct_issues.len();
        let zoom_pct = (d.zoom() / doc_view::ZOOM_100 * 100.0).round();
        let caret_page = d.caret_page() + 1;
        let job = self.device.read(cx).job;
        let theme = cx.theme();
        let (muted, hover, primary, danger) = (theme.muted_foreground, theme.secondary_hover, theme.primary, theme.danger);
        let strip = ribbon::chrome(cx).strip_bg;
        // Word's status bar items are flat cells that highlight on hover.
        let cell = move |id: &'static str| {
            h_flex().id(id).h_full().px_2().gap_1().items_center().hover(move |s| s.bg(hover))
        };
        // Clickable cells are real buttons, so UI Automation sees them under their text.
        let cell_btn = |id: &'static str, text: String, fg: Hsla, warn: bool| {
            Button::new(id)
                .ghost()
                .xsmall()
                .h_full()
                .rounded_none()
                .px_2()
                .accessibility_label(text.clone())
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(fg)
                        .when(warn, |el| el.child(gpui_kit::component::Icon::new(IconName::TriangleAlert).with_size(px(12.))))
                        .child(text),
                )
        };
        h_flex()
            .w_full()
            .h(px(24.))
            .px_1()
            .flex_shrink_0()
            .bg(strip)
            .text_color(muted)
            .text_xs()
            .child(cell("sb-page").child(format!("第 {caret_page} 页，共 {pages} 页")))
            .child(cell("sb-words").child(format!("{words} 个字")))
            .when(missing > 0, |el| {
                let chars: String = layout.missing.iter().take(12).collect();
                el.child(
                    cell_btn("sb-missing", format!("缺字 {missing}：{chars}"), danger, true)
                        .tooltip("打开导航窗格的缺字列表")
                        .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_nav(crate::nav_pane::NavTab::Missing, w, cx))),
                )
            })
            .when(punct_issues > 0, |el| {
                // 位置合理性检测: lines that still start with a closing mark (避头尾 off, or no
                // way to move it). Each click jumps to the next one.
                let doc = self.doc.clone();
                el.child(
                    cell_btn("sb-punct", format!("存在 {punct_issues} 处标点位置异常"), danger, true)
                        .tooltip("跳到下一处")
                        .on_click(ribbon_tabs::editor_action(doc, Box::new(doc_view::NextPunctIssue))),
                )
            })
            .child(cell_btn("sb-font", format!("字体：{font}"), muted, false).tooltip("打开字体库").on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_fonts(w, cx))))
            .child(cell("sb-template").child(format!("模板：{template}")))
            .when_some(self.sheet_change.filter(|_| job.is_none()), |el, (_, next)| el.child(cell("sb-sheet").text_color(primary).child(format!("请换纸 · 下一页：第 {} 页", next + 1))))
            .when_some(job, |el, j| {
                let s = format!("书写 第 {} 页 {:.0}%{}", j.page + 1, j.percent(), if j.paused { "（暂停）" } else { "" });
                el.child(
                    cell("sb-job")
                        .text_color(primary)
                        .child(div().w(px(60.)).h(px(4.)).rounded_full().bg(muted.opacity(0.3)).child(
                            div().h_full().rounded_full().bg(primary).w(relative((j.percent() / 100.0).clamp(0.0, 1.0))),
                        ))
                        .child(s),
                )
            })
            .child(div().flex_1())
            .child({
                let double = cx.global::<AppState>().settings.ui.double_page;
                h_flex()
                    .child(ribbon::icon_btn("sb-single", IconName::File, "单页").selected(!double).on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.edit_settings(cx, |st| st.settings.ui.double_page = false)
                    })))
                    .child(ribbon::icon_btn("sb-double", IconName::Columns2, "双页").selected(double).on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.edit_settings(cx, |st| st.settings.ui.double_page = true)
                    })))
            })
            .child(ribbon::icon_btn("sb-zout", IconName::Minus, "缩小").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.zoom_by(1.0 / 1.1, cx))))
            .child(div().w(px(110.)).px_1().child(Slider::new(&self.zoom_slider).accessibility_label("缩放")))
            .child(ribbon::icon_btn("sb-zin", IconName::Plus, "放大").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.zoom_by(1.1, cx))))
            .child(cell_btn("sb-zoom", format!("{zoom_pct}%"), muted, false).w(px(52.)).tooltip("缩放到 100%").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                t.doc.update(cx, |d, cx| d.set_zoom(doc_view::ZOOM_100, cx));
            })))
            .into_any_element()
    }

    fn zoom_by(&mut self, f: f32, cx: &mut Context<Self>) {
        self.doc.update(cx, |d, cx| {
            let z = d.zoom() * f;
            d.set_zoom(z, cx)
        });
    }

    /// Keep the status bar slider on the editor's zoom (Ctrl+wheel, buttons, 页宽 change it too).
    pub(super) fn sync_zoom_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pct = self.doc.read(cx).zoom() / doc_view::ZOOM_100 * 100.0;
        let v = zoom_to_slider(pct);
        if (self.zoom_slider.read(cx).value().start() - v).abs() > 0.01 {
            self.zoom_slider.update(cx, |s, cx| s.set_value(v, window, cx));
        }
    }

    /// Word-style task pane: a 设备控制 | 字符微调 switch (one view at a time, never stacked)
    /// and a close button over the chosen view.
    #[inline(never)]
    pub(super) fn task_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let card = ribbon::chrome(cx).card_bg;
        v_flex()
            .w(px(320.))
            .h_full()
            .flex_shrink_0()
            .bg(card)
            .border_l_1()
            .border_color(border)
            .child(
                h_flex()
                    .h(px(40.))
                    .px_3()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div().flex_1().child(
                            TabBar::new("pane-mode")
                                .small()
                                .segmented()
                                .selected_index(if self.pane_mode == PaneMode::Tune { 1 } else { 0 })
                                .children([Tab::new().label("设备控制"), Tab::new().label("字符微调")])
                                .on_click(cx.listener(|t, ix: &usize, _w, cx| {
                                    t.pane_mode = if *ix == 1 { PaneMode::Tune } else { PaneMode::Device };
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(ribbon::icon_btn("pane-close", IconName::Close, "关闭面板").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.show_pane = false;
                        cx.notify();
                    }))),
            )
            .map(|el| match self.pane_mode {
                PaneMode::Tune => el.child(div().id("tune-pane").flex_1().min_h_0().overflow_y_scroll().child(self.tune_card(cx))),
                PaneMode::Device => el
                    // Task cards only while they are live; the device controls keep the rest.
                    .when(self.sheet_change.is_some() && !self.device.read(cx).busy(), |el| el.child(self.sheet_card(cx)))
                    .when(self.resume.open, |el| el.child(self.resume_card(cx)))
                    .child(div().flex_1().min_h_0().child(self.device.clone())),
            })
            .into_any_element()
    }

    /// 换纸 card: shown after a page is written, until the next 书写. Information only: jogging,
    /// 设为原点 and every other control stay usable.
    fn sheet_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let Some((done, next)) = self.sheet_change else { return div().into_any_element() };
        v_flex()
            .gap_1()
            .p_3()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("请换纸"))
                    .child(Button::new("sheet-close").ghost().xsmall().label("关闭").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.sheet_change = None;
                        cx.notify();
                    }))),
            )
            .child(div().text_sm().child(format!("第 {} 页已写完。下一页：第 {} 页（已选中）", done + 1, next + 1)))
            .child(div().text_xs().text_color(muted).child("放好新纸；需要时点动微调并点「设为原点」。准备好后在「设备 › 书写」点「书写」。"))
            .into_any_element()
    }
}

/// Word's zoom slider is two-sided: the left half spans the minimum..100 %, the right half
/// 100 %..maximum, so 100 % always sits in the middle.
fn zoom_to_slider(pct: f32) -> f32 {
    let (lo, hi) = zoom_pct_range();
    if pct <= 100.0 { (pct - lo) / (100.0 - lo) * 50.0 } else { 50.0 + (pct - 100.0) / (hi - 100.0) * 50.0 }.clamp(0.0, 100.0)
}

pub(super) fn slider_to_zoom(v: f32) -> f32 {
    let (lo, hi) = zoom_pct_range();
    if v <= 50.0 { lo + v / 50.0 * (100.0 - lo) } else { 100.0 + (v - 50.0) / 50.0 * (hi - 100.0) }
}

fn zoom_pct_range() -> (f32, f32) {
    (doc_view::ZOOM_MIN / doc_view::ZOOM_100 * 100.0, doc_view::ZOOM_MAX / doc_view::ZOOM_100 * 100.0)
}

#[cfg(test)]
mod tests {
    use super::{slider_to_zoom, zoom_pct_range, zoom_to_slider};

    #[test]
    fn zoom_slider_centres_actual_size_and_round_trips_both_halves() {
        let (lo, hi) = zoom_pct_range();
        assert_eq!(zoom_to_slider(100.0), 50.0);
        for pct in [lo, (lo + 100.0) / 2.0, 100.0, (hi + 100.0) / 2.0, hi] {
            assert!((slider_to_zoom(zoom_to_slider(pct)) - pct).abs() < 0.001);
        }
    }
}
