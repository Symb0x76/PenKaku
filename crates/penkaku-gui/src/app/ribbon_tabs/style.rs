//! 手写: presets, effect strengths, script-specific fonts and handwriting samples.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;
use penkaku_core::handwriting::StyleFile;

use crate::app::fonts_ctl::Role;
use crate::app::{PenKakuApp, fmt_num};
use crate::ribbon::{self, big, group, small, stack};
use crate::state::AppState;

const SCRIPT_GROUP_W: f32 = 264.0;
const STRENGTH_GROUP_W: f32 = 300.0;

impl PenKakuApp {
    /// 风格预设 ▾: one-click switch + strength combinations (spacing / float ranges are untouched;
    /// those stay in the ↘ dialog).
    fn preset_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        small("style-preset", "风格预设", IconName::Settings2)
            .dropdown_caret(true)
            .tooltip("一键套用手写风格（只改开关和强度）")
            .dropdown_menu(move |m, _w, _cx| {
                [("工整（关闭随机与变形）", 0usize), ("轻微自然", 1), ("随性手写", 2)].into_iter().fold(m, |m, (label, k)| {
                    let this = this.clone();
                    m.item(PopupMenuItem::new(label).on_click(move |_, _w, cx| {
                        let _ = this.update(cx, |t, cx| t.edit_settings(cx, |st| apply_preset(&mut st.settings.style, k)));
                    }))
                })
                .separator()
                .item({
                    let this = this.clone();
                    PopupMenuItem::new("变形恢复推荐参数").on_click(move |_, _w, cx| {
                        let _ = this.update(cx, |t, cx| {
                            t.edit_settings(cx, |st| {
                                let d = &mut st.settings.style.deformation;
                                *d = penkaku_core::deformation::Deformation { enabled: d.enabled, base: d.base, shape: d.shape, ..penkaku_core::deformation::Deformation::recommended() };
                            })
                        });
                    })
                })
            })
            .into_any_element()
    }

    /// 手写强度: the dialog's most-used strengths as direct dropdowns; min/max ranges stay behind ↘.
    #[inline(never)]
    fn strength_group(&self, cx: &mut Context<Self>) -> AnyElement {
        const LEVELS: [f32; 11] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        let style = &cx.global::<AppState>().settings.style;
        let (d, hw) = (&style.deformation, &style.handwriting);
        let app = cx.entity().downgrade();
        let level = |id: &'static str, label: &'static str, tip: &'static str, cur: f32, fmt: fn(f32) -> String, opts: &'static [f32], set: fn(&mut StyleFile, f32)| {
            let app = app.clone();
            Button::new(id)
                .xsmall()
                .outline()
                .h(px(ribbon::ROW_H))
                .label(format!("{label} {}", fmt(cur)))
                .dropdown_caret(true)
                .tooltip(tip)
                .dropdown_menu(move |m, _w, _cx| {
                    opts.iter().fold(m, |m, &v| {
                        let app = app.clone();
                        m.item(PopupMenuItem::new(fmt(v)).checked(v == cur).on_click(move |_, _w, cx| {
                            let _ = app.update(cx, |t, cx| t.edit_settings(cx, |st| set(&mut st.settings.style, v)));
                        }))
                    })
                })
                .into_any_element()
        };
        let plain: fn(f32) -> String = fmt_num;
        let pct: fn(f32) -> String = |v| format!("{}%", fmt_num(v));
        let steps: fn(f32) -> String = |v| format!("±{}级", fmt_num(v));
        let this = cx.entity().downgrade();
        let launcher: ribbon::ClickFn = Box::new(move |_, w, cx| {
            let _ = this.update(cx, |t, cx| t.open_style_dialog(w, cx));
        });
        group(
            cx,
            "strength",
            "手写强度",
            ribbon::rows(
                STRENGTH_GROUP_W,
                [
                    ribbon::row()
                        .child(level("warp-deg", "扭曲", "字形扭曲幅度（0 = 不扭曲；需开启字形变形）", d.shape_degree, plain, &LEVELS, |s, v| {
                            // Pin the slant first, so changing the warp doesn't move it.
                            s.deformation.slant_degree.get_or_insert(s.deformation.shape_degree);
                            s.deformation.shape_degree = v;
                        }))
                        .child(level("slant-deg", "倾斜", "字形倾斜幅度（需开启字形变形）", d.slant(), plain, &LEVELS, |s, v| s.deformation.slant_degree = Some(v)))
                        .child(level("stroke-deg", "笔画", "笔画扰动幅度（需开启字形变形）", d.stroke_degree, plain, &[0.0, 0.5, 1.0, 1.5, 2.0], |s, v| s.deformation.stroke_degree = v))
                        .into_any_element(),
                    ribbon::row()
                        .child(level("cursive-gap", "连笔距离", "相距多近的笔画会连起来（相对字高）", hw.cursive.max_gap_pct, pct, &[20.0, 30.0, 40.0, 60.0, 80.0, 100.0], |s, v| {
                            s.handwriting.cursive.max_gap_pct = v
                        }))
                        .child(level("cursive-chance", "连笔概率", "满足距离时真正连笔的概率", hw.cursive.chance_pct, pct, &[20.0, 40.0, 60.0, 80.0, 100.0], |s, v| {
                            s.handwriting.cursive.chance_pct = v
                        }))
                        .into_any_element(),
                    ribbon::row()
                        .child(level("press-jitter", "随机轻重", "每个字的落笔轻重随机变化（随机排布开启时生效）", hw.press_jitter, steps, &[0.0, 0.5, 1.0, 1.5, 2.0], |s, v| {
                            s.handwriting.press_jitter = v
                        }))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child("字距与浮动范围 ↘"))
                        .into_any_element(),
                ],
            ),
            Some(launcher),
        )
        .into_any_element()
    }

    #[inline(never)]
    pub(super) fn tab_style(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = &cx.global::<AppState>().settings.style;
        let (hw, df) = (st.handwriting.clone(), st.deformation.clone());
        let (jit_on, base_on, shape_on) = (hw.enabled, df.enabled && df.base, df.enabled && df.shape);
        let this = cx.entity().downgrade();
        let launcher: ribbon::ClickFn = Box::new(move |_, w, cx| {
            let _ = this.update(cx, |t, cx| t.open_style_dialog(w, cx));
        });
        let preset = self.preset_menu(cx);
        h_flex()
            .h_full()
            .child(group(
                cx,
                "effects",
                "总开关与预设",
                h_flex().gap_1().child(stack([
                    ribbon::toggle("jitter", "随机排布", IconName::Shuffle, jit_on, "随机排布：字距、行首位置和上下浮动")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.style.handwriting.enabled = !jit_on);
                        }))
                        .into_any_element(),
                    ribbon::toggle("base", "基础变形", IconName::Scaling, base_on, "基础变形：胖瘦、高矮和旋转")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| {
                                let d = &mut st.settings.style.deformation;
                                d.base = !base_on;
                                d.enabled = d.base || d.shape;
                            });
                        }))
                        .into_any_element(),
                    ribbon::toggle("shape", "字形变形", IconName::Spline, shape_on, "字形变形：倾斜和笔画扰动")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| {
                                let d = &mut st.settings.style.deformation;
                                d.shape = !shape_on;
                                d.enabled = d.base || d.shape;
                            });
                        }))
                        .into_any_element(),
                ]))
                .child(stack([
                    ribbon::toggle("cursive", "连笔", IconName::Spline, hw.cursive.enabled, "连笔：同一字内相近的笔画不抬笔，用短弧线连起来")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.style.handwriting.cursive.enabled ^= true);
                        }))
                        .into_any_element(),
                    ribbon::toggle("drift", "智能偏移", IconName::Move, hw.intelligent_vertical_offset, "智能偏移：相邻字的上下浮动同向变化，更像真实书写")
                        .on_click(cx.listener(move |t, _: &ClickEvent, _w, cx| {
                            t.edit_settings(cx, |st| st.settings.style.handwriting.intelligent_vertical_offset ^= true);
                        }))
                        .into_any_element(),
                    preset,
                ])),
                Some(launcher),
            ))
            .child(self.strength_group(cx))
            .child(self.script_group(cx))
            .child(group(
                cx,
                "seed",
                "笔迹样本",
                h_flex()
                    .gap_1()
                    .child(big("reshuffle", "换一组", IconName::Shuffle).tooltip("换一组随机笔迹（刷新随机种子）").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.reshuffle(cx))))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("#{}", hw.seed % 100_000))),
                None,
            ))
            .into_any_element()
    }

    /// 中英文 group: letters and digits get their own font (role font), size (% of the Chinese
    /// size) and 字形 (the 手写效果 dialog's 英文 / 数字 tab); 消除中英空格.
    #[inline(never)]
    fn script_group(&self, cx: &mut Context<Self>) -> AnyElement {
        const PCTS: [f32; 9] = [70.0, 75.0, 80.0, 85.0, 90.0, 95.0, 100.0, 110.0, 120.0];
        let st = cx.global::<AppState>();
        let hw = &st.settings.style.handwriting;
        let scales = [hw.english.scale_pct, hw.number.scale_pct];
        // The button shows the role's font, so the row reads 英文 [巴拉体 ▾] [100% ▾] [字形].
        let font_name = |role: Role| -> SharedString {
            role.get(&st.settings.fonts.roles)
                .and_then(|key| st.fonts.get(key.local_id()))
                .map_or_else(|| "同中文".into(), |f| f.name.clone().into())
        };
        let names = [font_name(Role::English), font_name(Role::Number)];
        let app = cx.entity();
        let row = |k: usize, label: &'static str, role: Role| {
            let (a1, a2, a3) = (app.clone(), app.clone(), app.clone());
            let font = Button::new(("script-font", k))
                .xsmall()
                .outline()
                .h(px(ribbon::ROW_H))
                .w(px(92.))
                .justify_between()
                .child(div().flex_1().min_w_0().truncate().child(names[k].clone()))
                .dropdown_caret(true)
                .tooltip(format!("{}：{}", role.label(), names[k]))
                .dropdown_menu(move |m, _w, cx| {
                    let st = cx.global::<AppState>();
                    let current = role.get(&st.settings.fonts.roles).map(|key| key.local_id());
                    let a = a1.clone();
                    let m = m.item(PopupMenuItem::new("同中文（主线字体）").checked(current.is_none()).on_click(move |_, w, cx| a.update(cx, |t, cx| t.clear_role(role, w, cx))));
                    st.fonts.list().iter().fold(m, |m, f| {
                        let a = a1.clone();
                        let id = f.id;
                        m.item(PopupMenuItem::new(f.name.clone()).checked(current == Some(id)).on_click(move |_, w, cx| a.update(cx, |t, cx| t.set_role(id, role, w, cx))))
                    })
                });
            let size = Button::new(("script-size", k))
                .xsmall()
                .outline()
                .h(px(ribbon::ROW_H))
                .w(px(64.))
                .justify_between()
                .label(format!("{}%", fmt_num(scales[k])))
                .dropdown_caret(true)
                .tooltip("大小（相对中文字号）")
                .dropdown_menu(move |m, _w, cx| {
                    let cur = &cx.global::<AppState>().settings.style.handwriting;
                    let cur = if k == 0 { cur.english.scale_pct } else { cur.number.scale_pct };
                    PCTS.iter().fold(m, |m, &p| {
                        let a = a2.clone();
                        m.item(PopupMenuItem::new(format!("{}%", fmt_num(p))).checked(cur == p).on_click(move |_, _w, cx| {
                            a.update(cx, |t, cx| {
                                t.edit_settings(cx, |st| {
                                    let h = &mut st.settings.style.handwriting;
                                    if k == 0 { h.english.scale_pct = p } else { h.number.scale_pct = p }
                                })
                            })
                        }))
                    })
                });
            let shape = small(("script-shape", k), "字形", IconName::Settings2)
                // Distinct names: two buttons both called 字形 are ambiguous to UI Automation.
                .accessibility_label(format!("{label}字形设置"))
                .tooltip(format!("{label}字形：基线、上下浮动和变形"))
                .on_click(move |_: &ClickEvent, w, cx| a3.update(cx, |t, cx| t.open_style_tab(k + 1, w, cx)));
            ribbon::row().child(ribbon::field_label(label, cx)).child(font).child(size).child(shape).into_any_element()
        };
        let mixed = cx.global::<AppState>().settings.fonts.mix.len();
        group(
            cx,
            "script",
            "多语种与混用",
            ribbon::rows(
                SCRIPT_GROUP_W,
                [
                    row(0, "英文", Role::English),
                    row(1, "数字", Role::Number),
                    ribbon::row()
                        .child(
                            small("font-mix", if mixed > 0 { format!("多字体混用（{mixed} 款）…") } else { "多字体混用…".to_string() }, IconName::Shuffle)
                                .tooltip("在字体库中把多款字体加入混用，书写时随机换用")
                                .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_fonts(w, cx))),
                        )
                        .into_any_element(),
                ],
            ),
            None,
        )
        .into_any_element()
    }
}

/// 风格预设: 0 工整, 1 轻微自然, 2 随性手写. Only switches and strengths change.
fn apply_preset(s: &mut StyleFile, k: usize) {
    let (hw, d) = (&mut s.handwriting, &mut s.deformation);
    match k {
        0 => {
            hw.enabled = false;
            hw.cursive.enabled = false;
            (d.enabled, d.base, d.shape) = (false, false, false);
        }
        1 => {
            hw.enabled = true;
            hw.cursive.enabled = false;
            (d.enabled, d.base, d.shape) = (true, true, true);
            (d.shape_degree, d.slant_degree, d.stroke_degree) = (3.0, Some(3.0), 0.5);
        }
        _ => {
            hw.enabled = true;
            hw.cursive.enabled = true;
            (d.enabled, d.base, d.shape) = (true, true, true);
            (d.shape_degree, d.slant_degree, d.stroke_degree) = (7.0, Some(7.0), 1.5);
        }
    }
}
