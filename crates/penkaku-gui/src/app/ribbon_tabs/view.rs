//! 视图: page display, guides, theme and panel visibility.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, ThemeMode, h_flex};
use gpui_kit::*;

use crate::app::PenKakuApp;
use crate::doc_view;
use crate::ribbon::{self, big, group, small, stack};
use crate::state::AppState;

impl PenKakuApp {
    #[inline(never)]
    pub(super) fn tab_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let dark = cx.theme().mode == ThemeMode::Dark;
        let ui = cx.global::<AppState>().settings.ui.clone();
        let show_guides = ui.show_guides;
        let double = ui.double_page;
        let (nav, pane) = (self.nav_open(), self.show_pane);
        h_flex()
            .h_full()
            // 放大 / 缩小 live in the status bar; this keeps the one-click view modes.
            .child(group(
                cx,
                "pages",
                "显示模式",
                h_flex()
                    .gap_1()
                    .child(big("single", "单页", IconName::File).selected(!double).on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.edit_settings(cx, |st| st.settings.ui.double_page = false)
                    })))
                    .child(big("double", "双页", IconName::Columns2).selected(double).on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.edit_settings(cx, |st| st.settings.ui.double_page = true)
                    })))
                    .child(stack([
                        small("zfit", "页宽", IconName::StretchHorizontal)
                            .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.doc.update(cx, |d, cx| d.fit_width(cx))))
                            .into_any_element(),
                        small("z100", "100%", IconName::ZoomIn)
                            .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.doc.update(cx, |d, cx| d.set_zoom(doc_view::ZOOM_100, cx))))
                            .into_any_element(),
                    ])),
                None,
            ))
            .child(group(
                cx,
                "show",
                "显示",
                stack([
                    ribbon::toggle("guides", "格线", IconName::Grid3x3, show_guides, "在页面上显示模板的格线（不会写出）")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.ui.show_guides = !show_guides);
                        }))
                        .into_any_element(),
                    ribbon::toggle("line-numbers", "行号", IconName::ListOrdered, ui.line_numbers, "在每行左侧显示行号")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.ui.line_numbers = !st.settings.ui.line_numbers);
                        }))
                        .into_any_element(),
                    ribbon::toggle("page-numbers", "页码", IconName::FileDigit, ui.page_numbers, "在每页下方显示页码")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.ui.page_numbers = !st.settings.ui.page_numbers);
                        }))
                        .into_any_element(),
                ]),
                None,
            ))
            .child(group(
                cx,
                "look",
                "外观与面板",
                h_flex()
                    .gap_1()
                    .child(big("dark", "深色模式", IconName::Moon).selected(dark).tooltip("切换深色 / 浅色界面").on_click(move |_: &ClickEvent, window, cx| {
                        ribbon::set_theme(!dark, Some(window), cx);
                        let st = cx.global_mut::<AppState>();
                        st.settings.ui.dark = !dark;
                        st.save_settings();
                    }))
                    .child(stack([
                        ribbon::toggle("nav-pane", "导航窗格", IconName::PanelLeft, nav, "左侧导航窗格：搜索与缺字")
                            .on_click(cx.listener(move |t, _: &ClickEvent, w, cx| {
                                if nav {
                                    t.close_nav(w, cx);
                                } else {
                                    t.open_nav(crate::nav_pane::NavTab::Search, w, cx);
                                }
                            }))
                            .into_any_element(),
                        ribbon::toggle("side-pane", "设备与微调面板", IconName::PanelRight, pane, "右侧面板：设备控制 / 字符微调")
                            .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                                t.show_pane = !pane;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ])),
                None,
            ))
            .into_any_element()
    }
}
