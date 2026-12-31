//! 页面: template gallery, paper, margins and typesetting rules.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::NumberInput;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penkaku_core::layout::Ruling;

use crate::app::{PenKakuApp, Stage};
use crate::ribbon::{self, big, big_menu, group};
use crate::state::AppState;
use crate::templates_view::{kind_icon, preview};

const PAPERS: [(&str, (f32, f32)); 4] = [("A4", (210.0, 297.0)), ("A5", (148.0, 210.0)), ("B5", (176.0, 250.0)), ("16K", (184.0, 260.0))];
/// Word's margin presets (mm) as (left, top, right, bottom).
type Margins = (f32, f32, f32, f32);
const MARGINS: [(&str, Margins); 4] = [
    ("普通", (21.0, 20.0, 21.0, 20.0)),
    ("窄", (12.7, 12.7, 12.7, 12.7)),
    ("适中", (19.1, 25.4, 19.1, 25.4)),
    ("宽", (31.8, 25.4, 31.8, 25.4)),
];

impl PenKakuApp {
    #[inline(never)]
    pub(super) fn tab_layout(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let st = cx.global::<AppState>();
        let page = st.settings.page.clone();
        let active = page.template.clone();
        let templates = st.templates.templates.clone();
        let portrait = page.paper.0 <= page.paper.1;
        // 行距 only spaces free lines; ruled, grid and table templates set their own row pitch.
        let free_lines = st.active_template().is_none_or(|t| matches!(t.ruling(), Ruling::Free));
        let theme = cx.theme();
        let (accent, border, hover, muted) = (theme.primary, theme.border, theme.secondary, theme.muted_foreground);

        let w1 = this.clone();
        let paper_menu = big_menu("paper", "纸张大小", IconName::File).dropdown_menu(move |m, _w, _cx| {
            PAPERS.iter().fold(m, |m, (name, (w, h))| {
                let this = w1.clone();
                let (w, h) = (*w, *h);
                m.item(PopupMenuItem::new(format!("{name}  {w:.0} × {h:.0} mm")).on_click(move |_, _w, cx| {
                    let _ = this.update(cx, |t, cx| t.edit_page(cx, |p| p.paper = if p.paper.0 <= p.paper.1 { (w, h) } else { (h, w) }));
                }))
            })
        });
        let w2 = this.clone();
        let orient_menu = big_menu("orient", "纸张方向", if portrait { IconName::RectangleVertical } else { IconName::RectangleHorizontal })
            .dropdown_menu(move |m, _w, _cx| {
                let (a, b) = (w2.clone(), w2.clone());
                m.item(PopupMenuItem::new("纵向").icon(IconName::RectangleVertical).checked(portrait).on_click(move |_, _w, cx| {
                    let _ = a.update(cx, |t, cx| t.edit_page(cx, |p| p.paper = (p.paper.0.min(p.paper.1), p.paper.0.max(p.paper.1))));
                }))
                .item(PopupMenuItem::new("横向").icon(IconName::RectangleHorizontal).checked(!portrait).on_click(move |_, _w, cx| {
                    let _ = b.update(cx, |t, cx| t.edit_page(cx, |p| p.paper = (p.paper.0.max(p.paper.1), p.paper.0.min(p.paper.1))));
                }))
            });
        let w3 = this.clone();
        let current_margins = page.margins;
        let margin_menu = big_menu("margins", "页边距", IconName::Ruler).dropdown_menu(move |m, _w, _cx| {
            let m = MARGINS.iter().fold(m, |m, (name, mg)| {
                let this = w3.clone();
                let mg = *mg;
                m.item(
                    PopupMenuItem::new(format!("{name}  上 {:.1} 下 {:.1} 左 {:.1} 右 {:.1}", mg.1, mg.3, mg.0, mg.2))
                        .checked(mg == current_margins)
                        .on_click(move |_, _w, cx| {
                            let _ = this.update(cx, |t, cx| t.edit_page(cx, |p| p.margins = mg));
                        }),
                )
            });
            let this = w3.clone();
            m.separator().item(PopupMenuItem::new("自定义页面（模板管理）…").on_click(move |_, w, cx| {
                let _ = this.update(cx, |t, cx| t.open_backstage(Stage::Templates, w, cx));
            }))
        });

        // 排版规则 ▾: global rules, set once, so they live in a menu (full wording kept there).
        let w4 = this.clone();
        let rules = [
            ("标点避头尾：标点不出现在行首", page.kinsoku, 0usize),
            ("作文格：两个字母占一格（数字总是一格两个）", page.grid_pair_letters, 1),
            ("作文格分词：词语不跨行", page.grid_keep_words, 2),
        ];
        let typeset_menu = big_menu("typeset-rules", "排版规则", IconName::TextWrap).tooltip("避头尾、作文格字母和分词规则").dropdown_menu(move |m, _w, _cx| {
            rules.iter().fold(m, |m, &(label, on, k)| {
                let this = w4.clone();
                m.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _w, cx| {
                    let _ = this.update(cx, |t, cx| {
                        t.edit_settings(cx, |st| {
                            let p = &mut st.settings.page;
                            match k {
                                0 => p.kinsoku = !on,
                                1 => p.grid_pair_letters = !on,
                                _ => p.grid_keep_words = !on,
                            }
                        })
                    });
                }))
            })
        });
        // Template gallery: 空白 + every stored template, the active one outlined.
        let card = |id: usize, name: String, icon: IconName, t: Option<penkaku_template::Template>, selected: bool| {
            v_flex()
                .id(("gallery", id))
                .w(px(68.))
                .h(px(72.))
                .p_0p5()
                .items_center()
                .rounded_md()
                .border_2()
                .border_color(if selected { accent } else { gpui_kit::transparent_black() })
                .when(selected, |el| el.bg(accent.opacity(0.08)))
                .hover(|s| s.bg(hover))
                .cursor_pointer()
                .child(div().w(px(42.)).h(px(50.)).child(match t {
                    Some(t) => preview(Some(t), gpui_kit::white(), border).into_any_element(),
                    None => div().size_full().flex().items_center().justify_center().child(Icon::new(icon).with_size(px(22.))).into_any_element(),
                }))
                .child(div().w_full().text_center().text_xs().truncate().when(selected, |el| el.text_color(accent).font_weight(FontWeight::SEMIBOLD)).child(name))
        };
        let mut gallery = h_flex().id("gallery").gap_1().max_w(px(540.)).overflow_x_scroll().child(
            card(0, "空白页".into(), IconName::File, None, active.is_none())
                .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.apply_template(None, cx))),
        );
        for (i, t) in templates.into_iter().enumerate() {
            let name = t.name.clone();
            let selected = active.as_deref() == Some(name.as_str());
            let icon = kind_icon(&t.kind);
            gallery = gallery.child(
                card(i + 1, name.clone(), icon, Some(t), selected).on_click(cx.listener(move |a, _: &ClickEvent, _w, cx| a.apply_template(Some(name.clone()), cx))),
            );
        }

        // Template first: it decides paper, margins and ruling; free paper settings come next.
        h_flex()
            .h_full()
            .child(group(
                cx,
                "templates",
                "模板",
                h_flex().gap_1().child(gallery).child(
                    big("manage", "管理模板", IconName::LayoutGrid)
                        .tooltip("新建、导入和自定义模板（含页面尺寸）")
                        .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_backstage(Stage::Templates, w, cx))),
                ),
                None,
            ))
            .child(group(
                cx,
                "page",
                if free_lines && active.is_none() { "纸张与边距" } else { "纸张与边距（修改将转为空白页）" },
                h_flex().gap_0p5().child(paper_menu).child(orient_menu).child(margin_menu),
                None,
            ))
            .child(group(
                cx,
                "typeset",
                "行距与排版",
                h_flex().gap_1().child(ribbon::rows(
                    168.0,
                    [
                        ribbon::row()
                            .child(ribbon::field_label("行距", cx))
                            .child(div().flex_1().child(NumberInput::new(&self.line_height).small().accessibility_label("行距").suffix("mm").disabled(!free_lines)))
                            .into_any_element(),
                        ribbon::row()
                            .child(ribbon::field_label("字距", cx))
                            .child(div().flex_1().child(NumberInput::new(&self.char_spacing).small().accessibility_label("字距").suffix("mm")))
                            .into_any_element(),
                        ribbon::row()
                            .text_xs()
                            .text_color(muted)
                            .child("行距仅空白页；字距用于行排页")
                            .into_any_element(),
                    ],
                ))
                .child(typeset_menu),
                None,
            ))
            .into_any_element()
    }
}
