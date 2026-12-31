//! 字体库: local SVG fonts, nine cards per page, with a searchable character list.

use penkaku_core::font::tags::{GeometryTags, TagFilter};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::fonts_ctl::Role;
use penkaku_core::font::library::FontKey;
use crate::font_lib::LocalFont;
use crate::state::AppState;

pub(crate) const PER_PAGE: usize = 9;
const COLS: usize = 3;

pub enum FontsEvent {
    /// Use a font from the local store.
    UseLocal(i64),
    /// Delete a font from the local store.
    RemoveLocal(i64),
    /// 设为主线 / 英文 / 符号 / 数字字体.
    SetRole(i64, Role),
    /// Stop using a role font (falls back to the main font).
    ClearRole(Role),
    /// 加入混用 / 移出混用.
    ToggleMix(i64),
    /// 反转笔顺 on or off for one font.
    ToggleReverse(i64),
    /// New weight of a font in the mix.
    MixWeight(i64, f32),
    /// 换一组.
    RerollMix,
    /// 在文件夹中显示.
    Reveal(i64),
    /// 导出….
    Export(i64),
    /// 导入….
    Import,
    /// Open the default library folder.
    OpenFolder,
    /// 对比字体…: the pickable (id, name) and the fonts ticked at first.
    Compare(Vec<(i64, String)>, Vec<i64>),
}

pub struct FontsView {
    local_page: usize,
    search: Entity<InputState>,
    filter: TagFilter,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FontsEvent> for FontsView {}

impl FontsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索本地字体名称"));
        let sub = cx.subscribe_in(&search, window, |this, _s, ev: &InputEvent, _w, cx| {
            if matches!(ev, InputEvent::Change) {
                this.local_page = 0;
                cx.notify();
            }
        });
        let obs = cx.observe_global::<AppState>(|_, cx| cx.notify());
        Self { local_page: 0, search, filter: TagFilter::default(), _subs: vec![sub, obs] }
    }

    fn local_fonts<'a>(&self, fonts: &'a [LocalFont], mid: Option<GeometryTags>, cx: &App) -> Vec<&'a LocalFont> {
        let st = cx.global::<AppState>();
        let query = self.search.read(cx).value().trim().to_lowercase();
        fonts.iter().filter(|f| {
            (query.is_empty() || f.name.to_lowercase().contains(&query)) && (self.filter.is_empty() ||
                mid.is_some_and(|mid| st.font_summaries.get(&f.id).and_then(|s| s.geometry).is_some_and(|t| t.matches(self.filter, &mid))))
        }).collect()
    }

    /// 筛选 menu: one side of each axis, or either.
    fn filter_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        type Axis = fn(&mut TagFilter) -> &mut Option<bool>;
        let axes: [(Axis, &'static str, &'static str); 3] = [(|f| &mut f.slanted, "端正", "倾斜"), (|f| &mut f.compact, "舒展", "紧凑"), (|f| &mut f.tall, "方正", "修长")];
        let f = self.filter;
        let n = [f.slanted, f.compact, f.tall].iter().flatten().count();
        let v = cx.entity().downgrade();
        let label = if n == 0 { "筛选".to_string() } else { format!("筛选（{n}）") };
        Button::new("geo-filter").ghost().xsmall().icon(IconName::ListFilter).label(label).tooltip("按笔画几何筛选：端正/倾斜、舒展/紧凑、方正/修长").dropdown_menu(move |m, _w, _cx| {
            let set = |axis: Axis, side: Option<bool>| {
                let v = v.clone();
                move |_: &ClickEvent, _w: &mut Window, cx: &mut App| {
                    let _ = v.update(cx, |t, cx| {
                        let mut nf = t.filter;
                        *axis(&mut nf) = side;
                        t.filter = nf;
                        t.local_page = 0;
                        cx.notify();
                    });
                }
            };
            let mut m = m;
            for (axis, no, yes) in axes {
                let mut cur = f;
                let cur = *axis(&mut cur);
                m = m
                    .item(PopupMenuItem::new(no).checked(cur == Some(false)).on_click(set(axis, if cur == Some(false) { None } else { Some(false) })))
                    .item(PopupMenuItem::new(yes).checked(cur == Some(true)).on_click(set(axis, if cur == Some(true) { None } else { Some(true) })))
                    .separator();
            }
            let v = v.clone();
            m.item(PopupMenuItem::new("清除筛选").disabled(n == 0).on_click(move |_, _w, cx| {
                let _ = v.update(cx, |t, cx| {
                    t.filter = TagFilter::default();
                    t.local_page = 0;
                    cx.notify();
                });
            }))
        })
        .into_any_element()
    }

    fn card(&self, c: &LocalFont, mid: Option<GeometryTags>, cx: &mut Context<Self>) -> AnyElement {
        let st = cx.global::<AppState>();
        let is_active = st.active_font.as_ref().map(|f| f.id) == Some(c.id);
        let summary = st.font_summaries.get(&c.id);
        let invalid = summary.is_some_and(|s| s.chars.is_empty());
        let theme = cx.theme();
        let (fg, muted, border, accent, hover_bg, band) = (
            theme.foreground,
            theme.muted_foreground,
            theme.border,
            theme.primary,
            theme.secondary,
            if theme.mode.is_dark() { hsla(0., 0., 1., 0.03) } else { hsla(0., 0., 0., 0.025) },
        );
        let id = c.id;

        let face = crate::font_preview::face(id, 56.0, 250.0, cx).unwrap_or_else(|| {
            let label = if invalid { "无法读取字形" } else if summary.is_none() { "正在读取…" } else { "暂无预览" };
            div().text_sm().text_color(muted).child(label).into_any_element()
        });

        let action = if is_active {
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(accent)
                .child(Icon::new(IconName::Check).with_size(px(13.)))
                .child("使用中")
                .into_any_element()
        } else {
            Button::new(("card-use", id as usize))
                .xsmall()
                .primary()
                .label("使用")
                .disabled(invalid)
                .on_click(cx.listener(move |_, _ev: &ClickEvent, _w, cx| cx.emit(FontsEvent::UseLocal(id))))
                .into_any_element()
        };

        let mut tags = vec![format!("{} 字", summary.map_or(c.entry.chars, |s| s.chars.len()))];
        if let Some((g, mid)) = summary.and_then(|s| s.geometry).zip(mid) {
            tags.push(g.labels(&mid).join(""));
        }
        match c.entry.meta.source {
            penkaku_core::font::svg::FontSource::Imported => tags.push("导入".into()),
            penkaku_core::font::svg::FontSource::Generated => tags.push("自制".into()),
            penkaku_core::font::svg::FontSource::Cloud { .. } => {}
        }
        if !c.entry.copies.is_empty() {
            tags.push(format!("另有 {} 份", c.entry.copies.len()));
        }
        let meta = tags.join(" · ");
        let path = c.entry.path.display().to_string();
        let can_remove = !is_active && c.entry.path.parent() == Some(st.fonts.library.default_dir.as_path());
        let badge = role_badge(id, cx);
        v_flex()
            .id(("font-card", id as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_lg()
            .border_1()
            .border_color(if is_active { accent } else { border })
            .when(is_active, |el| el.shadow_xs())
            .overflow_hidden()
            .hover(move |s| s.border_color(accent.opacity(0.7)).bg(hover_bg))
            .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
            .child(
                // Preview band: the font's own face, centred.
                div().flex_1().min_h_0().bg(band).flex().items_center().justify_center().px_3().text_color(fg).child(face),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .gap_0p5()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(c.name.clone()))
                            .child(Button::new(("chars", id as usize)).ghost().xsmall().label("查看字符")
                                .disabled(summary.is_none() || invalid)
                                .on_click(move |_: &ClickEvent, window, cx| CharacterList::open(id, window, cx)))
                            .child(self.card_menu(id, can_remove, cx))
                            .child(action),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(muted)
                            .child(div().flex_1().min_w_0().truncate().child(meta))
                            .when_some(badge, |el, b| el.child(div().text_color(accent).child(b))),
                    ),
            )
            .into_any_element()
    }

    /// Three rows of three; empty slots keep their place so cards never change size.
    fn grid(&self, fonts: &[&LocalFont], mid: Option<GeometryTags>, cx: &mut Context<Self>) -> AnyElement {
        let mut cards: Vec<_> = fonts.iter().skip(self.local_page * PER_PAGE).take(PER_PAGE).map(|c| Some(self.card(c, mid, cx))).collect();
        cards.resize_with(PER_PAGE, || None);
        let mut rows = Vec::new();
        let mut it = cards.into_iter();
        for r in 0..PER_PAGE / COLS {
            let row: Vec<AnyElement> = (&mut it).take(COLS).map(|c| c.unwrap_or_else(|| div().flex_1().into_any_element())).collect();
            rows.push(h_flex().id(("font-row", r)).flex_1().min_h_0().gap_3().children(row));
        }
        v_flex().flex_1().min_h_0().gap_3().children(rows).into_any_element()
    }

    fn pager(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let n = pages(count);
        let label = format!("共 {count} 款 · 第 {} / {n} 页", self.local_page + 1);
        let prev = self.local_page > 0;
        let next = self.local_page + 1 < n;
        h_flex()
            .gap_1()
            .child(Button::new("prev").ghost().small().icon(IconName::ChevronLeft).tooltip("上一页").disabled(!prev).on_click(cx.listener(
                move |this, _e: &ClickEvent, _w, cx| {
                    this.local_page = this.local_page.saturating_sub(1);
                    cx.notify();
                },
            )))
            .child(div().min_w(px(84.)).flex().justify_center().text_sm().child(label))
            .child(Button::new("next").ghost().small().icon(IconName::ChevronRight).tooltip("下一页").disabled(!next).on_click(cx.listener(
                move |this, _e: &ClickEvent, _w, cx| {
                    this.local_page += 1;
                    cx.notify();
                },
            )))
            .into_any_element()
    }
}

/// "主线 · 英文 · 混用×2" for the roles a library font plays; `None` when it plays none.
fn role_badge(id: i64, cx: &App) -> Option<String> {
    let f = &cx.global::<AppState>().settings.fonts;
    let key = FontKey::from_local_id(id);
    let mut parts: Vec<String> = Role::ALL.iter().filter(|r| r.get(&f.roles) == Some(&key)).map(|r| r.label().trim_end_matches("字体").to_string()).collect();
    if let Some(m) = f.mix.iter().find(|m| m.key == key) {
        parts.push(format!("混用×{}", m.weight));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl FontsView {
    /// ⋯ on a library card: roles, mix, folder, export, delete.
    fn card_menu(&self, id: i64, can_remove: bool, cx: &mut Context<Self>) -> AnyElement {
        let v = cx.entity().downgrade();
        Button::new(("card-menu", id as usize))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis).with_size(px(13.)))
            .tooltip("更多")
            .dropdown_menu(move |m, _w, cx| {
                let f = &cx.global::<AppState>().settings.fonts;
                let key = FontKey::from_local_id(id);
                let in_mix = f.mix.iter().any(|m| m.key == key);
                let reversed = f.fix_fonts.get(&key).is_some_and(|x| x.reverse_strokes);
                let emit = |ev: fn(i64) -> FontsEvent| {
                    let v = v.clone();
                    move |_: &ClickEvent, _w: &mut Window, cx: &mut App| {
                        let _ = v.update(cx, |_, cx| cx.emit(ev(id)));
                    }
                };
                let mut m = m;
                for role in Role::ALL {
                    let v = v.clone();
                    let on = role.get(&f.roles) == Some(&key);
                    m = m.item(PopupMenuItem::new(format!("设为{}", role.label())).checked(on).on_click(move |_, _w, cx| {
                        let _ = v.update(cx, |_, cx| cx.emit(if on { FontsEvent::ClearRole(role) } else { FontsEvent::SetRole(id, role) }));
                    }));
                }
                m.separator()
                    .item(PopupMenuItem::new(if in_mix { "移出混用" } else { "加入混用" }).on_click(emit(FontsEvent::ToggleMix)))
                    // For fonts stored back to front (e.g. 「三」 starting with its bottom stroke).
                    .item(PopupMenuItem::new("反转笔顺").checked(reversed).on_click(emit(FontsEvent::ToggleReverse)))
                    .item(PopupMenuItem::new("在文件夹中显示").on_click(emit(FontsEvent::Reveal)))
                    .item(PopupMenuItem::new("导出…").on_click(emit(FontsEvent::Export)))
                    .separator()
                    .item(PopupMenuItem::new("从字体库删除").disabled(!can_remove).on_click(emit(FontsEvent::RemoveLocal)))
            })
            .into_any_element()
    }

    /// 本地字体 header: the role fonts, the mix (weights, 换一组), import and the folder.
    fn library_bar(&self, count: usize, mid: Option<GeometryTags>, cx: &mut Context<Self>) -> AnyElement {
        let st = cx.global::<AppState>();
        let f = &st.settings.fonts;
        let name = |k: Option<&FontKey>| k.and_then(|k| st.fonts.name_of(k.local_id())).unwrap_or_else(|| "—".into());
        let muted = cx.theme().muted_foreground;
        let roles = Role::ALL
            .iter()
            .map(|r| {
                let who = if *r != Role::Main && r.get(&f.roles).is_none() { "同主线".to_string() } else { name(r.get(&f.roles)) };
                format!("{}：{who}", r.label().trim_end_matches("字体"))
            })
            .collect::<Vec<_>>()
            .join("　");
        let mix: Vec<(i64, String, f32)> = f.mix.iter().map(|m| (m.key.local_id(), name(Some(&m.key)), m.weight)).collect();
        let v = cx.entity().downgrade();
        let mut mix_row = h_flex().gap_1().text_xs().text_color(muted).child("混用：");
        if mix.is_empty() {
            mix_row = mix_row.child("未启用（卡片 ⋯ › 加入混用）");
        }
        for (id, n, w) in mix {
            let v = v.clone();
            mix_row = mix_row.child(Button::new(("mixw", id as usize)).ghost().xsmall().label(format!("{n} ×{w}")).dropdown_menu(move |m, _w, _cx| {
                [1.0f32, 2.0, 3.0, 5.0].into_iter().fold(m, |m, x| {
                    let v = v.clone();
                    m.item(PopupMenuItem::new(format!("权重 {x}")).checked(x == w).on_click(move |_, _w, cx| {
                        let _ = v.update(cx, |_, cx| cx.emit(FontsEvent::MixWeight(id, x)));
                    }))
                })
            }));
        }
        let mix_on = !f.mix.is_empty();
        v_flex()
            .gap_1()
            .child(h_flex().gap_2().text_xs().child(div().flex_1().min_w_0().truncate().child(roles)).child(div().text_color(muted).child("（卡片 ⋯ 可设置）")))
            .child(
                h_flex()
                    .gap_2()
                    .child(mix_row)
                    .when(mix_on, |el| {
                        el.child(Button::new("reroll").ghost().xsmall().icon(IconName::Shuffle).label("换一组").on_click(cx.listener(|_t, _e: &ClickEvent, _w, cx| cx.emit(FontsEvent::RerollMix))))
                    })
                    .child(div().flex_1())
                    .child(self.filter_menu(cx))
                    .child(self.compare_button(count, mid, cx))
                    .child(Button::new("import").ghost().xsmall().icon(IconName::FolderInput).label("导入…").on_click(cx.listener(|_t, _e: &ClickEvent, _w, cx| cx.emit(FontsEvent::Import))))
                    .child(
                        Button::new("open-dir")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FolderOpen)
                            .label("打开字体文件夹")
                            .on_click(cx.listener(|_t, _e: &ClickEvent, _w, cx| cx.emit(FontsEvent::OpenFolder))),
                    ),
            )
            .into_any_element()
    }
}

impl FontsView {
    /// 对比字体…: the 筛选's fonts, the active one and the rest of this page ticked first; the
    /// app opens the dialog with the document's first line.
    fn compare_button(&self, count: usize, mid: Option<GeometryTags>, cx: &mut Context<Self>) -> AnyElement {
        Button::new("compare-fonts")
            .ghost()
            .xsmall()
            .icon(IconName::Columns2)
            .label("对比字体…")
            .tooltip("同一段文字并排看几个字体")
            .disabled(count < 2)
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                let st = cx.global::<AppState>();
                let fonts = this.local_fonts(st.fonts.list(), mid, cx);
                let active = st.active_font.as_ref().map(|f| f.id);
                let page = fonts.iter().skip(this.local_page * PER_PAGE).take(PER_PAGE).map(|f| f.id);
                let want = active.into_iter().chain(page).collect();
                let choices = fonts.into_iter().map(|f| (f.id, f.name.clone())).collect();
                cx.emit(FontsEvent::Compare(choices, want));
            }))
            .into_any_element()
    }
}

/// Pages needed for `n` cards (at least one, so an empty list still shows page 1 of 1).
fn pages(n: usize) -> usize {
    n.div_ceil(PER_PAGE).max(1)
}

impl Render for FontsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = cx.global::<AppState>();
        let dir = st.fonts.dir().display().to_string();
        let mid = GeometryTags::median(&st.font_summaries.values().filter_map(|s| s.geometry).collect::<Vec<_>>());
        let store = st.fonts.clone();
        let fonts = self.local_fonts(store.list(), mid, cx);
        self.local_page = self.local_page.min(pages(fonts.len()) - 1);
        let muted = cx.theme().muted_foreground;
        let body = if fonts.is_empty() {
            let label = if st.fonts.list().is_empty() {
                "请将单线 .svg 字体直接放入上方文件夹，或点「导入…」选择 SVG 或 ZIP 文件。"
            } else {
                "没有匹配的字体，请更改搜索词或清除筛选。"
            };
            v_flex().flex_1().items_center().justify_center().text_color(muted).child(label).into_any_element()
        } else {
            self.grid(&fonts, mid, cx)
        };
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(div().id("font-path").text_sm().truncate().child(format!("将单线 .svg 字体放入此文件夹：{dir}"))
                .tooltip(move |w, cx| Tooltip::new(dir.clone()).build(w, cx)))
            .child(h_flex().gap_2()
                .child(div().w(px(280.)).child(Input::new(&self.search).small().prefix(Icon::new(IconName::Search).small()).cleanable(true)))
                .child(div().flex_1())
                .child(self.pager(fonts.len(), cx)))
            .child(self.library_bar(fonts.len(), mid, cx))
            .child(body)
    }
}

/// Show the characters present in the file, and check text without switching the active font.
pub(crate) struct CharacterList {
    id: i64,
    query: Entity<InputState>,
    _sub: Subscription,
    _obs: Subscription,
}

impl CharacterList {
    pub(crate) fn open(id: i64, window: &mut Window, cx: &mut App) {
        let Some(name) = cx.global::<AppState>().fonts.name_of(id) else { return };
        let view = cx.new(|cx| {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("输入文字，检查哪些字已收录"));
            let sub = cx.subscribe_in(&query, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            let obs = cx.observe_global::<AppState>(|_, cx| cx.notify());
            Self { id, query, _sub: sub, _obs: obs }
        });
        window.open_dialog(cx, move |d, _, _| d.title(format!("{name} · 字符表")).w(px(680.)).child(view.clone()));
    }
}

fn check_text(chars: &[char], query: &str) -> (String, String) {
    let mut seen = std::collections::HashSet::new();
    query.chars().filter(|c| !c.is_whitespace() && seen.insert(*c)).partition(|c| chars.binary_search(c).is_ok())
}

const CHARS_PER_ROW: usize = 28;

fn character_rows(chars: &[char], range: std::ops::Range<usize>) -> impl Iterator<Item = (usize, String)> {
    chars.chunks(CHARS_PER_ROW).enumerate().skip(range.start).take(range.len()).map(|(i, row)| {
        let mut text = String::new();
        for &ch in row {
            if ch.is_whitespace() || ch.is_control() {
                text.push_str(&format!(" [U+{:04X}] ", ch as u32));
            } else {
                text.push(ch);
            }
        }
        (i, text)
    })
}

impl Render for CharacterList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = cx.global::<AppState>();
        let Some(summary) = st.font_summaries.get(&self.id) else {
            return div().child("正在更新字体库，请稍后重新打开字符表。").into_any_element();
        };
        let chars = &summary.chars;
        let (found, missing) = check_text(chars, &self.query.read(cx).value());
        let muted = cx.theme().muted_foreground;
        let id = self.id;
        let rows = uniform_list("characters", chars.len().div_ceil(CHARS_PER_ROW), move |range, _, cx| {
            let Some(summary) = cx.global::<AppState>().font_summaries.get(&id) else { return Vec::new() };
            character_rows(&summary.chars, range).map(|(i, text)| {
                div().id(("char-row", i)).h(px(30.)).whitespace_nowrap().overflow_x_scroll().child(text)
            }).collect()
        });
        v_flex().gap_3()
            .child(Input::new(&self.query).small().cleanable(true))
            .when(!found.is_empty() || !missing.is_empty(), |el| el.child(
                v_flex().id("coverage").max_h(px(80.)).overflow_y_scroll()
                    .when(!found.is_empty(), |el| el.child(div().text_sm().child(format!("已收录：{found}"))))
                    .when(!missing.is_empty(), |el| el.child(div().text_sm().text_color(cx.theme().danger).child(format!("未收录：{missing}"))))
            ))
            .child(div().text_xs().text_color(muted).child(format!("字体文件共收录 {} 个字符，按 Unicode 排列", chars.len())))
            .child(rows.h(px(320.)).w_full())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{CHARS_PER_ROW, character_rows, check_text};

    #[test]
    fn scrolled_rows_are_contiguous_and_include_the_partial_last_row() {
        let mut chars = vec!['甲'; CHARS_PER_ROW];
        chars.extend(['乙'; CHARS_PER_ROW]);
        chars.extend([' ', '好']);
        let rows: Vec<_> = character_rows(&chars, 1..3).collect();
        assert_eq!(rows, [(1, "乙".repeat(CHARS_PER_ROW)), (2, " [U+0020] 好".into())]);
    }

    #[test]
    fn file_coverage_checks_unique_characters_in_input_order() {
        let font = penkaku_core::font::Font::from_json(include_bytes!("../../penkaku-core/tests/fixtures/font_fixture.json")).unwrap();
        let summary = crate::font_preview::FontSummary::new(&font, "示例");
        assert_eq!(summary.chars, ['.', 'A', '你', '好']);
        assert_eq!(check_text(&summary.chars, "好 A你好写写！"), ("好A你".into(), "写！".into()));
    }
}
