//! 开始: clipboard, text formatting, editing, contextual table tools and output.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::NumberInput;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penkaku_core::layout::{Align, Ruling};

use super::editor_action;
use crate::app::{PenKakuApp, fmt_num};
use crate::doc_view::{self, DocView};
use crate::ribbon::{self, big, group, small, stack};
use crate::state::AppState;

/// Widths of the multi-row groups (each row fills its group); each keeps ~10 px of slack so
/// a control never gets clipped.
const FONT_GROUP_W: f32 = 232.0;
const PARA_GROUP_W: f32 = 164.0;

impl PenKakuApp {
    #[inline(never)]
    pub(super) fn tab_home(&self, cx: &mut Context<Self>) -> AnyElement {
        let act = |a: Box<dyn Action>| editor_action(self.doc.clone(), a);
        let st = cx.global::<AppState>();
        let has_fonts = !st.fonts.list().is_empty();
        let font_size = st.settings.page.font_size;
        let ruling = st.active_template().map(|t| t.ruling());
        let grid = matches!(ruling, Some(Ruling::Grid { .. }));
        let free_lines = ruling.as_ref().is_none_or(|r| matches!(r, Ruling::Free));
        let table = matches!(ruling, Some(Ruling::Table { .. }));
        let fs = self.doc.read(cx).format_state(cx);
        let sel = fs.selected;
        let doc = self.doc.clone();
        let (align, indented) = {
            let d = self.doc.read(cx).doc();
            (d.align(), d.indented())
        };
        h_flex()
            .h_full()
            .child(group(
                cx,
                "clip",
                "剪贴板",
                h_flex().gap_1().child(big("paste", "粘贴", IconName::ClipboardPaste).on_click(act(Box::new(doc_view::Paste)))).child(stack([
                    small("cut", "剪切", IconName::Scissors).on_click(act(Box::new(doc_view::Cut))).into_any_element(),
                    small("copy", "复制", IconName::Copy).on_click(act(Box::new(doc_view::Copy))).into_any_element(),
                    small("painter", "格式刷", IconName::Paintbrush)
                        .selected(fs.painter)
                        .tooltip("单击：刷一次；双击：一直刷到按 Esc")
                        .on_click({
                            let doc = doc.clone();
                            move |e: &ClickEvent, _w, cx| doc.update(cx, |d, cx| d.arm_painter(e.click_count() > 1, cx))
                        })
                        .into_any_element(),
                ])),
                None,
            ))
            .child(group(
                cx,
                "font",
                "字体",
                ribbon::rows(
                    FONT_GROUP_W,
                    [
                        // The picker's first entry opens 字体库 (see `FontItem::library`).
                        ribbon::row()
                            .child(
                                div().flex_1().child(
                                    Select::new(&self.font_select)
                                        .small()
                                        .accessibility_label("字体")
                                        .placeholder(if sel && fs.font.is_none() {
                                            "所选内容中字体不统一"
                                        } else if has_fonts {
                                            "选择字体"
                                        } else {
                                            "打开字体库添加字体"
                                        })
                                        .menu_width(px(300.)),
                                ),
                            )
                            .into_any_element(),
                        ribbon::row()
                            .child(ribbon::field_label("字号", cx))
                            .child(div().flex_1().child(NumberInput::new(&self.font_size).small().accessibility_label("字号")))
                            .child(ribbon::icon_btn("grow", IconName::AArrowUp, "增大字号").on_click(cx.listener(move |t, _: &ClickEvent, w, cx| {
                                t.bump_size(10.0, font_size, w, cx)
                            })))
                            .child(ribbon::icon_btn("shrink", IconName::AArrowDown, "减小字号").on_click(cx.listener(move |t, _: &ClickEvent, w, cx| {
                                t.bump_size(-10.0, font_size, w, cx)
                            })))
                            .child(self.pen_colour_menu(fs.colour))
                            .into_any_element(),
                        self.format_buttons(&fs),
                    ],
                ),
                None,
            ))
            .child(group(
                cx,
                "para",
                "段落",
                ribbon::rows(
                    PARA_GROUP_W,
                    [
                        ribbon::row()
                            .justify_between()
                            .child(ribbon::icon_btn("al-left", IconName::TextAlignStart, "左对齐").selected(align == Align::Left).on_click(act(Box::new(doc_view::AlignLeft))))
                            .child(ribbon::icon_btn("al-center", IconName::TextAlignCenter, "居中").selected(align == Align::Center).on_click(act(Box::new(doc_view::AlignCenter))))
                            .child(ribbon::icon_btn("al-right", IconName::TextAlignEnd, "右对齐").selected(align == Align::Right).on_click(act(Box::new(doc_view::AlignRight))))
                            .child(
                                ribbon::icon_btn("al-justify", IconName::TextAlignJustify, "两端对齐")
                                    .selected(align == Align::Justify)
                                    .on_click(act(Box::new(doc_view::AlignJustify))),
                            )
                            .child(
                                ribbon::icon_btn("indent", IconName::ListIndentIncrease, "首行缩进 (Tab)")
                                    .selected(indented)
                                    .on_click(act(Box::new(doc_view::ToggleIndent))),
                            )
                            .into_any_element(),
                        // 行距 only spaces free lines; ruled / grid / table templates set their own.
                        ribbon::row()
                            .child(ribbon::field_label("行距", cx))
                            .map(|el| {
                                if free_lines {
                                    el.child(div().flex_1().child(NumberInput::new(&self.line_height).small().accessibility_label("行距").suffix("mm")))
                                } else {
                                    el.child(div().text_xs().text_color(cx.theme().muted_foreground).child("由模板决定"))
                                }
                            })
                            .into_any_element(),
                        ribbon::row()
                            .child(
                                small("tune", "字符微调", IconName::Move)
                                    .tooltip("在右侧面板微调选中字符的位置、大小和变形")
                                    .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.open_tune(cx))),
                            )
                            // Only the composition grid can combine characters: hidden elsewhere.
                            .when(grid, |el| {
                                el.child(
                                    small("combine", "合并内容", IconName::Combine)
                                        .tooltip("选中的几个字写在同一格内（再点一次取消）")
                                        .on_click(act(Box::new(doc_view::Combine))),
                                )
                            })
                            .into_any_element(),
                    ],
                ),
                None,
            ))
            .child(self.edit_group(cx))
            .child(crate::insert_ui::insert_group(self.doc.clone(), cx))
            .when_some(crate::insert_ui::object_tools(self.doc.clone(), cx), |el, g| el.child(g))
            .when(table, |el| {
                let view = self.doc.clone();
                let overflowing = view.read(cx).layout_doc().overflowing().count();
                let tint = cx.theme().primary.opacity(0.06);
                el.child(group(
                    cx,
                    "table",
                    "表格功能",
                    h_flex().gap_1().child(stack([
                        small("next-cell", "下一格 (Tab)", IconName::ArrowRight).on_click(act(Box::new(doc_view::ToggleIndent))).into_any_element(),
                        small("prev-cell", "上一格 (Shift+Tab)", IconName::ArrowLeft).on_click(act(Box::new(doc_view::PrevCell))).into_any_element(),
                    ])).child(stack([
                        small("overflow", if overflowing > 0 { format!("批量溢出 ({overflowing})") } else { "批量溢出".to_string() }, IconName::TriangleAlert)
                            .on_click({
                                let view = view.clone();
                                move |_: &ClickEvent, w, cx| crate::table_ui::open_batch_overflow(view.clone(), w, cx)
                            })
                            .into_any_element(),
                        small("batch", "批量导入…", IconName::Import)
                            .on_click({
                                let view = view.clone();
                                move |_: &ClickEvent, w, cx| crate::table_ui::open_batch_import(view.clone(), w, cx)
                            })
                            .into_any_element(),
                        small("refresh", "刷新数据", IconName::RefreshCw)
                            .dropdown_menu(move |m, _w, _cx| {
                                let (v1, v2) = (view.clone(), view.clone());
                                m.item(PopupMenuItem::new("刷新数据(本页)").on_click(move |_, w, cx| crate::table_ui::refresh_data(&v1, false, w, cx)))
                                    .item(PopupMenuItem::new("刷新数据(所有页)").on_click(move |_, w, cx| crate::table_ui::refresh_data(&v2, true, w, cx)))
                            })
                            .into_any_element(),
                    ])),
                    None,
                )
                // Contextual group: tinted, like Word's 表格工具.
                .bg(tint))
            })
            .child(self.output_group(cx))
            .into_any_element()
    }

    /// 编辑: 查找 / 替换 and a 文本清理 menu (全选 and the two space clean-ups). 撤销 / 重做 live
    /// in the title bar's quick access toolbar only.
    #[inline(never)]
    fn edit_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let doc = self.doc.clone();
        let done = |n: usize| if n == 0 { "没有需要消除的空格".to_string() } else { format!("已消除 {n} 处空格") };
        group(
            cx,
            "edit",
            "编辑",
            stack([
                small("find", "查找", IconName::Search)
                    .tooltip(format!("在导航窗格中搜索 ({})", ribbon::shortcut("F")))
                    .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_nav(crate::nav_pane::NavTab::Search, w, cx)))
                    .into_any_element(),
                small("replace", "替换", IconName::Replace)
                    .tooltip(if cfg!(target_os = "macos") { "查找并替换 (⌥⌘F)".to_string() } else { "查找并替换 (Ctrl+H)".to_string() })
                    .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_find(true, w, cx)))
                    .into_any_element(),
                small("text-clean", "文本清理", IconName::RemoveFormatting)
                    .dropdown_caret(true)
                    .tooltip("按手写习惯整理文字：首行空行、统一正文、空格、标点、箭头（统一正文作用于全文；其余有选中时只处理选中部分）")
                    .dropdown_menu(move |m, _w, _cx| {
                        // Each item runs one clean-up on the document and reports the count.
                        let item = |label: &'static str, f: fn(&mut penkaku_doc::EditDoc) -> usize, msg: fn(usize) -> String| {
                            let d = doc.clone();
                            PopupMenuItem::new(label).on_click(move |_, w, cx| {
                                let n = d.update(cx, |d, cx| d.clean(f, cx));
                                w.push_notification(gpui_kit::component::notification::Notification::info(msg(n)), cx);
                            })
                        };
                        let replaced = |n: usize| if n == 0 { "没有需要替换的符号".to_string() } else { format!("已替换 {n} 处") };
                        let (d_all, d_arrow) = (doc.clone(), doc.clone());
                        let removed = |n: usize| if n == 0 { "没有需要清理的内容".to_string() } else { format!("已清理 {n} 处") };
                        let body_msg = |n: usize| if n == 0 { "全文已是正文".to_string() } else { format!("已统一 {n} 个字为正文") };
                        let (d_tbl, d_blank) = (doc.clone(), doc.clone());
                        m.item(PopupMenuItem::new("全选").on_click(editor_action(doc.clone(), Box::new(doc_view::SelectAll))))
                            .separator()
                            .item(item("清理 Markdown 标记（# ** > --- 链接、emoji）", |d| d.clean_markdown(), removed))
                            .item(item("去句末句号（解题 / 手写模式，删段末的 。）", |d| d.drop_final_periods(), removed))
                            .item(PopupMenuItem::new("表格挤行（新行溢出 ≤2 字可缩字；其余保持原字号均衡两行）").on_click(move |_, w, cx| {
                                let (shrunk, balanced) = d_tbl.update(cx, |d, cx| d.squeeze_table_cells(cx));
                                let msg = match (shrunk, balanced) {
                                    (0, 0) => "没有需要挤行的表格单元格".to_string(),
                                    (n, 0) => format!("已压缩 {n} 个表格单元格"),
                                    (0, n) => format!("已均衡 {n} 个表格单元格换行"),
                                    (s, b) => format!("已压缩 {s} 个、均衡 {b} 个表格单元格换行"),
                                };
                                w.push_notification(gpui_kit::component::notification::Notification::info(msg), cx);
                            }))
                            .separator()
                            .item(PopupMenuItem::new("一键按手写整理（下面全部）").on_click(move |_, w, cx| clean_with_arrows(d_all.clone(), true, w, cx)))
                            .separator()
                            .item(PopupMenuItem::new("消除首行空行（删掉正文和每页开头的空行）").on_click(move |_, w, cx| {
                                let n = d_blank.update(cx, |d, cx| d.remove_leading_blank_lines(cx));
                                let msg = if n == 0 { "没有首行空行".to_string() } else { format!("已消除 {n} 个首行空行") };
                                w.push_notification(gpui_kit::component::notification::Notification::info(msg), cx);
                            }))
                            .item(item("将全文统一为正文（清除字体、字号、标题等格式）", |d| d.unify_body_text(), body_msg))
                            .item(PopupMenuItem::new("箭头写成一笔（-> 改成 →，多横杠改成长箭头）").on_click(move |_, w, cx| clean_with_arrows(d_arrow.clone(), false, w, cx)))
                            .item(item("标点改半角（，；：！？（） 改成 ,;:!?()）", |d| d.halve_punct(), replaced))
                            .item(item("消除符号两侧空格（-> = + < > 等）", |d| d.remove_operator_spaces(), done))
                            .item(item("消除中英空格（中文与英文、数字之间）", |d| d.remove_cjk_latin_spaces(), done))
                            .item(item("消除标点空格（英文标点后的正常空格保留）", |d| d.remove_punct_spaces(), done))
                    })
                    .into_any_element(),
            ]),
            None,
        )
        .into_any_element()
    }

    /// 书写与输出: the one primary action of the tab (书写 the selected page), page pick,
    /// G-code export and the device pane, so the 开始 tab closes the edit → write loop.
    #[inline(never)]
    fn output_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let dev = self.device.read(cx);
        let (connected, running) = (dev.is_connected(), dev.job.is_some());
        let write = big("home-write", "书写", IconName::PencilLine)
            .disabled(running)
            .tooltip(if connected { "书写选中的页" } else { "先连接设备（点击打开设备面板）" })
            .on_click(cx.listener(move |t, _: &ClickEvent, w, cx| {
                if connected {
                    t.start_job(w, cx);
                } else {
                    t.show_device_pane();
                    w.push_notification(gpui_kit::component::notification::Notification::warning("请先连接设备"), cx);
                    cx.notify();
                }
            }));
        let pick = self.page_pick("home-page-pick", cx);
        group(
            cx,
            "output",
            "书写与输出",
            h_flex()
                .gap_1()
                .child(if connected && !running { write.primary() } else { write })
                .child(stack([
                    pick,
                    small("home-export", "导出 G-code…", IconName::FileDown)
                        .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.export(w, cx)))
                        .into_any_element(),
                    small("home-pane", if self.show_pane { "隐藏面板" } else { "设备面板" }, IconName::PanelRight)
                        .on_click(cx.listener(Self::toggle_device_pane))
                        .into_any_element(),
                ])),
            None,
        )
        .into_any_element()
    }

    /// 笔色: the pen colour of the selected text (多色绘制 writes each colour with its own pen).
    #[inline(never)]
    fn pen_colour_menu(&self, colour: Option<Option<[u8; 3]>>) -> AnyElement {
        const PENS: [(&str, Option<[u8; 3]>); 4] = [("黑色（默认）", None), ("红色", Some([255, 0, 0])), ("蓝色", Some([0, 0, 255])), ("绿色", Some([0, 128, 0]))];
        let doc = self.doc.clone();
        // A bar under the palette shows the selection's pen (striped grey when mixed).
        let bar = match colour {
            Some(Some([r, g, b])) => gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])).into(),
            Some(None) => gpui_kit::black(),
            None => gpui_kit::hsla(0., 0., 0.6, 1.),
        };
        Button::new("pen-colour")
            .ghost()
            .xsmall()
            .accessibility_label("笔色")
            .tooltip("笔色（选中文字）")
            .child(
                v_flex()
                    .items_center()
                    .child(Icon::new(IconName::Palette).with_size(px(14.)))
                    .child(div().w(px(14.)).h(px(3.)).mt(px(1.)).rounded_sm().bg(bar)),
            )
            .dropdown_menu(move |m, _w, _cx| {
                PENS.iter().fold(m, |m, &(name, c)| {
                    let doc = doc.clone();
                    m.item(PopupMenuItem::new(name).on_click(move |_, w, cx| {
                        if doc.read(cx).doc().selection().is_empty() {
                            w.push_notification(gpui_kit::component::notification::Notification::warning("请先选中要换色的文字"), cx);
                            return;
                        }
                        doc.update(cx, |d, cx| d.set_colour(c, cx));
                    }))
                })
            })
            .into_any_element()
    }

    /// 倾斜 ▾, 下划线, 删除线, 上标, 下标, 标题, 清除格式 (on the selection).
    #[inline(never)]
    fn format_buttons(&self, fs: &doc_view::FormatState) -> AnyElement {
        let act = |a: Box<dyn Action>| editor_action(self.doc.clone(), a);
        let doc = self.doc.clone();
        let (right, left) = (fs.tilt_right, fs.tilt_left);
        ribbon::row()
            .justify_between()
            .child(ribbon::icon_btn("tilt", IconName::Italic, "倾斜").selected(right || left).dropdown_menu(move |m, _w, _cx| {
                m.item(PopupMenuItem::new("右倾斜 (Ctrl+I)").checked(right).on_click(editor_action(doc.clone(), Box::new(doc_view::TiltRight))))
                    .item(PopupMenuItem::new("左倾斜").checked(left).on_click(editor_action(doc.clone(), Box::new(doc_view::TiltLeft))))
            }))
            .child(ribbon::icon_btn("underline", IconName::Underline, "下划线 (Ctrl+U)").selected(fs.underline).on_click(act(Box::new(doc_view::ToggleUnderline))))
            .child(ribbon::icon_btn("strike", IconName::Strikethrough, "删除线").selected(fs.strike).on_click(act(Box::new(doc_view::ToggleStrike))))
            .child(ribbon::icon_btn("sup", IconName::Superscript, "上标 (Ctrl+Shift+=)").selected(fs.sup).on_click(act(Box::new(doc_view::ToggleSuper))))
            .child(ribbon::icon_btn("sub", IconName::Subscript, "下标 (Ctrl+=)").selected(fs.sub).on_click(act(Box::new(doc_view::ToggleSub))))
            .child(ribbon::icon_btn("title", IconName::Heading, "标题 (Ctrl+B)").selected(fs.title).on_click(act(Box::new(doc_view::ToggleTitle))))
            .child(ribbon::icon_btn("clear-format", IconName::RemoveFormatting, "清除格式").on_click(act(Box::new(doc_view::ClearFormat))))
            .into_any_element()
    }

    /// A+ / A−: the selection's size, else the document's.
    fn bump_size(&mut self, delta: f32, doc_size: f32, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc.read(cx).doc().selection().is_empty() {
            self.set_font_size(doc_size + delta, window, cx);
        } else {
            self.doc.update(cx, |d, cx| d.bump_run_size(delta, cx));
        }
    }

    fn set_font_size(&mut self, v: f32, window: &mut Window, cx: &mut Context<Self>) {
        let v = v.clamp(5.0, 1000.0);
        self.font_size.update(cx, |s, cx| s.set_value(fmt_num(v), window, cx));
        self.edit_settings(cx, |st| st.settings.page.font_size = v);
    }
}

/// 一键按手写整理 (`all`) or 箭头写成一笔. When the text would get an arrow the writing fonts
/// lack (drawn from their `-` and `>`, or not at all), ask first: 转换 writes the arrow, 保持原样
/// keeps `->` as typed and still does the rest of 一键整理.
fn clean_with_arrows(doc: Entity<DocView>, all: bool, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::notification::Notification;
    let run = move |doc: &Entity<DocView>, convert: bool, w: &mut Window, cx: &mut App| {
        let n = doc.update(cx, |d, cx| if all { d.clean_handwriting(convert, cx) } else if convert { d.clean(|e| e.join_arrows(), cx) } else { 0 });
        let msg = match (n, all) {
            (0, true) => "已经符合手写习惯，没有改动".to_string(),
            (0, false) => "没有需要替换的箭头".to_string(),
            (n, true) => format!("已整理 {n} 处"),
            (n, false) => format!("已替换 {n} 处"),
        };
        w.push_notification(Notification::info(msg), cx);
    };
    let arrows = doc.read(cx).arrows_to_join();
    let (composed, missing) = cx.global::<AppState>().arrow_coverage(&arrows);
    if composed.is_empty() && missing.is_empty() {
        run(&doc, true, window, cx);
        return;
    }
    let quote = |v: &[char]| v.iter().map(|c| format!("「{c}」")).collect::<String>();
    let mut text = String::new();
    if !composed.is_empty() {
        text += &format!("当前字体里没有{}。转换后会用字体自己的「-」「>」拼成一笔写出，箭杆和箭头连写，看起来像手写，但不是字体原有的字形。", quote(&composed));
    }
    if !missing.is_empty() {
        text += &format!("当前字体里没有{}，也拼不出来（缺少「-」「=」或「<」「>」），转换后会显示为缺字。", quote(&missing));
    }
    text += if all { "\n\n选「保持原样」：箭头保留为 -> 这样的两个字符，其他整理照常进行。" } else { "\n\n选「保持原样」：不做改动。" };
    window.open_dialog(cx, move |d, _w, _cx| {
        let (yes, no) = (doc.clone(), doc.clone());
        d.title("箭头写成一笔？").w(px(440.)).child(div().text_sm().child(text.clone())).footer(
            h_flex()
                .justify_end()
                .gap_2()
                .child(Button::new("arrow-keep").small().label("保持原样").on_click(move |_: &ClickEvent, w, cx| {
                    w.close_dialog(cx);
                    run(&no, false, w, cx);
                }))
                .child(Button::new("arrow-convert").small().primary().label("转换").on_click(move |_: &ClickEvent, w, cx| {
                    w.close_dialog(cx);
                    run(&yes, true, w, cx);
                })),
        )
        .on_ok({
            let doc_ok = doc.clone();
            move |_, w, cx| {
                run(&doc_ok, true, w, cx);
                true
            }
        })
    });
}
