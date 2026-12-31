//! Word-style chrome building blocks: the window chrome palette, title bar controls, large
//! buttons (icon over label), small buttons (icon beside label, stacked up to three), captioned
//! groups with an optional dialog launcher ↘, and the tab strip items.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penkaku_core::config::ThemePreference;

/// Ribbon card height (controls + group caption).
pub const RIBBON_H: f32 = 100.0;
/// Custom title bar height (Word draws its own caption with the quick access toolbar).
pub const TITLE_H: f32 = 36.0;

/// Label of the 外观 choices.
pub fn theme_pref_label(pref: ThemePreference) -> &'static str {
    match pref {
        ThemePreference::System => "跟随系统",
        ThemePreference::Light => "浅色",
        ThemePreference::Dark => "深色",
    }
}

/// Resolve 跟随系统 against the OS appearance and apply it. Keeps the native window chrome in
/// step on platforms that support forcing it (macOS), and leaves it to the system otherwise.
pub fn apply_theme(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    let appearance = match window.as_ref() {
        Some(window) => window.appearance(),
        None => cx.window_appearance(),
    };
    let dark = match pref {
        ThemePreference::System => matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark),
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
    };
    cx.set_window_appearance(match pref {
        ThemePreference::System => None,
        ThemePreference::Light => Some(WindowAppearance::Light),
        ThemePreference::Dark => Some(WindowAppearance::Dark),
    });
    set_theme(dark, window, cx);
}

/// Switch light/dark and install the app palette. `Theme::update` projects every colour onto
/// the component tokens and the Base layer (scrollbars, resize handles) so surfaces, text,
/// hover states and the Word-blue accent stay consistent in both modes.
pub fn set_theme(dark: bool, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, window, cx);
    Theme::update(cx, |t| {
        if dark {
            dark_palette(t);
        } else {
            light_palette(t);
        }
        // Toasts sit above the status bar, so they never cover the ribbon's right-hand groups.
        t.notification.placement = Anchor::BottomRight;
        t.notification.margins.bottom = px(24. + 12.);
    });
}

/// Word blue #2B579A in the light theme, lightened on dark surfaces.
fn accent_blue(dark: bool) -> (Hsla, Hsla, Hsla) {
    let (h, s) = (215.0 / 360.0, 0.56);
    if dark {
        (hsla(h, s, 0.52, 1.0), hsla(h, s, 0.58, 1.0), hsla(h, s, 0.46, 1.0))
    } else {
        (hsla(h, s, 0.39, 1.0), hsla(h, s, 0.45, 1.0), hsla(h, s, 0.33, 1.0))
    }
}

fn light_palette(t: &mut Theme) {
    let h = 215.0 / 360.0;
    let (blue, blue_hover, blue_active) = accent_blue(false);
    t.primary = blue;
    t.primary_hover = blue_hover;
    t.primary_active = blue_active;
    t.primary_foreground = gpui_kit::white();
    t.button_primary = blue;
    t.button_primary_hover = blue_hover;
    t.button_primary_active = blue_active;
    t.button_primary_foreground = gpui_kit::white();
    // Ghost hover and toggle "on" fill need more weight on a white card than the stock washes.
    t.accent = hsla(0., 0., 0., 0.07);
    t.accent_foreground = t.foreground;
    t.secondary_active = hsla(h, 0.62, 0.88, 1.0);
    t.button_secondary_active = t.secondary_active;
    t.scrollbar_thumb = hsla(0., 0., 0.45, 0.72);
    t.scrollbar_thumb_hover = hsla(0., 0., 0.30, 0.85);
    t.slider_bar = blue;
    t.slider_thumb = gpui_kit::white();
    t.caret = blue;
}

fn dark_palette(t: &mut Theme) {
    let h = 215.0 / 360.0;
    let (blue, blue_hover, blue_active) = accent_blue(true);
    let blue_soft = hsla(h, 0.45, 0.30, 1.0);
    let fg = hsla(0., 0., 0.96, 1.0);
    let muted_fg = hsla(0., 0., 0.68, 1.0);
    let bg = hsla(0., 0., 0.12, 1.0);
    let popover = hsla(0., 0., 0.17, 1.0);
    let muted = hsla(0., 0., 0.16, 1.0);
    let secondary = hsla(0., 0., 0.25, 1.0);
    let secondary_hover = hsla(0., 0., 0.29, 1.0);
    let border = hsla(0., 0., 0.30, 1.0);
    let input = hsla(0., 0., 0.34, 1.0);
    let ink = hsla(0., 0., 0.08, 1.0);
    let red = hsla(0., 0.72, 0.64, 1.0);
    let green = hsla(142.0 / 360.0, 0.60, 0.55, 1.0);
    let amber = hsla(38.0 / 360.0, 0.92, 0.60, 1.0);
    let cyan = hsla(199.0 / 360.0, 0.80, 0.60, 1.0);
    let transparent = t.transparent;

    // Surfaces: one coherent neutral grey ramp instead of near-black panels between grey chrome.
    t.background = bg;
    t.foreground = fg;
    t.muted = muted;
    t.muted_foreground = muted_fg;
    t.popover = popover;
    t.popover_foreground = fg;
    t.border = border;
    t.input = input;
    t.ring = blue;
    t.caret = blue;
    t.group_box = muted;
    t.group_box_foreground = fg;
    t.secondary = secondary;
    t.secondary_hover = secondary_hover;
    t.secondary_active = blue_soft;
    t.secondary_foreground = fg;
    t.accent = hsla(0., 0., 1., 0.10);
    t.accent_foreground = fg;

    // Accent and buttons.
    t.primary = blue;
    t.primary_hover = blue_hover;
    t.primary_active = blue_active;
    t.primary_foreground = gpui_kit::white();
    t.button_primary = blue;
    t.button_primary_hover = blue_hover;
    t.button_primary_active = blue_active;
    t.button_primary_foreground = gpui_kit::white();
    t.button_secondary = secondary;
    t.button_secondary_hover = secondary_hover;
    t.button_secondary_active = blue_soft;
    t.button_secondary_foreground = fg;
    t.selection = hsla(h, 0.72, 0.45, 1.0);

    // Status colours: bright enough for text/icons on dark, with readable soft buttons and tags.
    t.danger = red;
    t.danger_hover = hsla(0., 0.72, 0.70, 1.0);
    t.danger_active = hsla(0., 0.70, 0.55, 1.0);
    t.danger_foreground = gpui_kit::white();
    t.button_danger = red.opacity(0.18);
    t.button_danger_hover = red.opacity(0.28);
    t.button_danger_active = red.opacity(0.36);
    t.button_danger_foreground = hsla(0., 0.86, 0.74, 1.0);
    t.success = green;
    t.success_hover = hsla(142.0 / 360.0, 0.62, 0.62, 1.0);
    t.success_active = hsla(142.0 / 360.0, 0.55, 0.46, 1.0);
    t.success_foreground = ink;
    t.button_success = green.opacity(0.16);
    t.button_success_hover = green.opacity(0.24);
    t.button_success_active = green.opacity(0.32);
    t.button_success_foreground = hsla(142.0 / 360.0, 0.62, 0.70, 1.0);
    t.warning = amber;
    t.warning_hover = hsla(38.0 / 360.0, 0.92, 0.68, 1.0);
    t.warning_active = hsla(38.0 / 360.0, 0.90, 0.52, 1.0);
    t.warning_foreground = ink;
    t.button_warning = amber.opacity(0.16);
    t.button_warning_hover = amber.opacity(0.24);
    t.button_warning_active = amber.opacity(0.32);
    t.button_warning_foreground = hsla(38.0 / 360.0, 0.92, 0.72, 1.0);
    t.info = cyan;
    t.info_hover = hsla(199.0 / 360.0, 0.80, 0.68, 1.0);
    t.info_active = hsla(199.0 / 360.0, 0.78, 0.52, 1.0);
    t.info_foreground = ink;
    t.button_info = cyan.opacity(0.16);
    t.button_info_hover = cyan.opacity(0.24);
    t.button_info_active = cyan.opacity(0.32);
    t.button_info_foreground = hsla(199.0 / 360.0, 0.82, 0.72, 1.0);

    // Controls and lists.
    t.link = blue;
    t.link_hover = blue_hover;
    t.link_active = blue_active;
    t.progress_bar = blue;
    t.slider_bar = blue;
    t.slider_thumb = fg;
    t.switch = hsla(0., 0., 0.34, 1.0);
    t.switch_thumb = fg;
    t.skeleton = hsla(0., 0., 0.18, 1.0);
    t.scrollbar = transparent;
    t.scrollbar_thumb = hsla(0., 0., 1., 0.28);
    t.scrollbar_thumb_hover = hsla(0., 0., 1., 0.45);
    t.drag_border = blue;
    t.drop_target = blue.opacity(0.20);
    t.colors.list = popover;
    t.list_hover = secondary_hover;
    t.list_active = blue_soft;
    t.list_active_border = blue;
    t.list_even = popover;
    t.list_head = popover;
    t.tab = hsla(0., 0., 0.17, 1.0);
    t.tab_active = hsla(0., 0., 0.28, 1.0);
    t.tab_active_foreground = fg;
    t.tab_foreground = muted_fg;
    t.tab_bar = hsla(0., 0., 0.16, 1.0);
    t.tab_bar_segmented = hsla(0., 0., 0.20, 1.0);
    t.title_bar = hsla(0., 0., 0.14, 1.0);
    t.title_bar_border = border;
    t.status_bar = hsla(0., 0., 0.16, 1.0);
    t.status_bar_border = border;
}

/// Word 365 "Colorful" chrome colours, derived from the light/dark mode and the accent.
pub struct Chrome {
    /// Title bar fill, its text/icon colour and the hover wash for its buttons.
    pub title_bg: Hsla,
    pub title_fg: Hsla,
    pub title_hover: Hsla,
    /// Tab strip, the gutter around the ribbon card and the status bar.
    pub strip_bg: Hsla,
    /// The ribbon card and task panes.
    pub card_bg: Hsla,
    /// The grey desk behind the pages.
    pub desk: Hsla,
}

pub fn chrome(cx: &App) -> Chrome {
    let t = cx.theme();
    if t.mode.is_dark() {
        Chrome {
            title_bg: hsla(0., 0., 0.14, 1.),
            title_fg: t.foreground,
            title_hover: hsla(0., 0., 1., 0.08),
            strip_bg: hsla(0., 0., 0.16, 1.),
            card_bg: hsla(0., 0., 0.20, 1.),
            desk: hsla(0., 0., 0.10, 1.),
        }
    } else if !cfg!(target_os = "windows") {
        // macOS / Linux: a light caption, as Word for Mac draws beside the system buttons.
        Chrome {
            title_bg: hsla(0., 0., 0.953, 1.),
            title_fg: t.foreground,
            title_hover: hsla(0., 0., 0., 0.06),
            strip_bg: hsla(0., 0., 0.953, 1.),
            card_bg: gpui_kit::white(),
            desk: hsla(0., 0., 0.902, 1.),
        }
    } else {
        // Windows: Word's blue caption.
        Chrome {
            title_bg: t.primary,
            title_fg: gpui_kit::white(),
            title_hover: hsla(0., 0., 1., 0.16),
            strip_bg: hsla(0., 0., 0.953, 1.),
            card_bg: gpui_kit::white(),
            desk: hsla(0., 0., 0.902, 1.),
        }
    }
}

/// Minimise / maximise / close in the title bar colours. On Windows the OS handles the clicks
/// through the hit-test areas (snap layouts on hover over maximise included).
pub fn window_controls(window: &Window, c: &Chrome) -> impl IntoElement {
    let fg = c.title_fg;
    let ctl = |id: &'static str, icon: IconName, area: WindowControlArea, hover: Hsla, hover_fg: Hsla| {
        div()
            .id(id)
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(fg)
            .hover(move |s| s.bg(hover).text_color(hover_fg))
            .window_control_area(area)
            .child(Icon::new(icon).with_size(px(14.)))
    };
    let max_icon = if window.is_maximized() { IconName::WindowRestore } else { IconName::WindowMaximize };
    h_flex()
        .h_full()
        .flex_shrink_0()
        .child(ctl("win-min", IconName::WindowMinimize, WindowControlArea::Min, c.title_hover, fg))
        .child(ctl("win-max", max_icon, WindowControlArea::Max, c.title_hover, fg))
        .child(ctl("win-close", IconName::WindowClose, WindowControlArea::Close, hsla(355. / 360., 0.86, 0.47, 1.), gpui_kit::white()))
}

/// Icon-only button for the title bar (quick access toolbar).
pub fn title_btn(id: impl Into<ElementId>, icon: IconName, tip: impl Into<SharedString>, c: &Chrome) -> Stateful<Div> {
    let hover = c.title_hover;
    let tip: SharedString = tip.into();
    div()
        .id(id.into())
        // Inside the caption's drag area: without this, Windows treats the click as a title bar
        // drag, and on macOS/Linux the TitleBar starts a window move on mouse-down.
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .size(px(28.))
        .rounded_sm()
        .flex()
        .items_center()
        .justify_center()
        .text_color(c.title_fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(Icon::new(icon).with_size(px(15.)))
}

/// Shortcut label for the platform's command key: "Ctrl+S" or "⌘S".
pub fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") { format!("⌘{key}") } else { format!("Ctrl+{key}") }
}

/// Redo is Ctrl+Y on Windows/Linux, ⇧⌘Z on macOS.
pub fn redo_shortcut() -> String {
    if cfg!(target_os = "macos") { "⇧⌘Z".into() } else { "Ctrl+Y".into() }
}

/// A boxed click handler (group dialog launchers).
pub type ClickFn = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Large ribbon button: 28 px icon above a one-line label (▾ when it opens a menu).
pub fn big(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: IconName) -> Button {
    big_inner(id, label.into(), icon, false)
}

/// Large button that opens a menu (adds ▾ under the label).
pub fn big_menu(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: IconName) -> Button {
    big_inner(id, label.into(), icon, true)
}

fn big_inner(id: impl Into<ElementId>, label: SharedString, icon: IconName, caret: bool) -> Button {
    Button::new(id).ghost().h(px(70.)).min_w(px(52.)).px_1p5().accessibility_label(label.clone()).child(
        v_flex()
            .items_center()
            .gap_1()
            .child(Icon::new(icon).with_size(px(28.)))
            .child(
                h_flex()
                    .gap_0p5()
                    .text_xs()
                    .child(label)
                    .when(caret, |el| el.child(Icon::new(IconName::ChevronDown).with_size(px(10.)))),
            ),
    )
}

/// Height of one control row; every ribbon group lays out up to three of them on this grid so
/// rows line up across groups (small inputs are 24 px too).
pub const ROW_H: f32 = 24.0;

/// Small ribbon button: 16 px icon + label, for 3-row stacks.
pub fn small(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: IconName) -> Button {
    Button::new(id).ghost().xsmall().h(px(ROW_H)).justify_start().icon(Icon::new(icon).with_size(px(15.))).label(label)
}

/// On/off ribbon setting: a small icon + short label button, highlighted while on (Word's
/// toggle buttons, not a checkbox); the long explanation goes in the tooltip.
pub fn toggle(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: IconName, on: bool, tip: impl Into<SharedString>) -> Button {
    // Full width, so the highlights in one stack are the same size.
    small(id, label, icon).w_full().selected(on).tooltip(tip)
}

/// One control row on the ribbon grid.
pub fn row() -> Div {
    h_flex().h(px(ROW_H)).items_center().gap_1()
}

/// Up to three rows, as a block of the given width (rows fill it).
pub fn rows(w: f32, items: impl IntoIterator<Item = AnyElement>) -> Div {
    v_flex().w(px(w)).gap_0p5().justify_center().children(items)
}

/// A fixed-width caption in front of a row's controls (字号, 英文, …), so the controls line up.
pub fn field_label(text: &'static str, cx: &App) -> Div {
    div().w(px(28.)).flex_shrink_0().text_xs().text_color(cx.theme().muted_foreground).child(text)
}

/// Icon-only small button (ribbon, status bar).
pub fn icon_btn(id: impl Into<ElementId>, icon: IconName, tip: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().xsmall().icon(Icon::new(icon).with_size(px(15.))).tooltip(tip)
}

/// Small controls in columns of at most three rows. More than three wrap to a second
/// column so they never overflow the fixed ribbon height (the caller keeps items in order).
pub fn stack(items: impl IntoIterator<Item = AnyElement>) -> Div {
    let mut cols: Vec<Vec<AnyElement>> = Vec::new();
    for item in items {
        if cols.last().is_none_or(|c| c.len() == 3) {
            cols.push(Vec::new());
        }
        cols.last_mut().expect("just pushed").push(item);
    }
    let col = |items: Vec<AnyElement>| v_flex().gap_0p5().justify_center().children(items.into_iter().map(|it| row().child(it)));
    if cols.len() <= 1 {
        return col(cols.pop().unwrap_or_default());
    }
    h_flex().gap_1().items_center().justify_center().children(cols.into_iter().map(col))
}

/// A captioned ribbon group followed by a short inset divider, with an optional ↘ launcher.
pub fn group(
    cx: &App,
    id: &'static str,
    label: &'static str,
    body: impl IntoElement,
    launcher: Option<ClickFn>,
) -> Div {
    let theme = cx.theme();
    let (muted, border) = (theme.muted_foreground, theme.border);
    let column = v_flex()
        .h_full()
        .px_2()
        .child(h_flex().flex_1().items_center().gap_1().child(body))
        .child(
            h_flex()
                .h(px(18.))
                .justify_center()
                .text_xs()
                .text_color(muted)
                .child(label)
                .when_some(launcher, |el, f| {
                    el.child(
                        Button::new(SharedString::from(format!("{id}-launch")))
                            .ghost()
                            .xsmall()
                            .ml_1()
                            .icon(Icon::new(IconName::ArrowDownRight).with_size(px(10.)))
                            .tooltip(format!("{label}设置…"))
                            .on_click(f),
                    )
                }),
        );
    h_flex().flex_none().h_full().child(column).child(div().w(px(1.)).h(px(RIBBON_H - 26.)).bg(border))
}

/// A ribbon tab title; the selected one is semibold in the accent colour over a short bar.
/// A real button (not a bare div), so UI Automation sees it under its label.
pub fn tab_item(id: usize, label: &'static str, selected: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let (fg, accent) = (theme.foreground, theme.primary);
    Button::new(("ribbon-tab", id))
        .ghost()
        .h(px(32.))
        .px_3()
        .rounded_t_md()
        .rounded_b_none()
        .accessibility_label(label)
        .child(
            v_flex()
                .h_full()
                .items_center()
                .justify_end()
                .text_sm()
                .text_color(if selected { accent } else { fg })
                .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(label)
                .child(div().w_full().mt_1().mb_0p5().h(px(3.)).rounded_full().when(selected, |el| el.bg(accent))),
        )
}

/// 文件: Word's filled accent tab that opens the Backstage, set apart from the ribbon tabs.
pub fn file_tab(cx: &App) -> Button {
    let theme = cx.theme();
    Button::new("ribbon-tab-file")
        .primary()
        .h(px(26.))
        .mb(px(4.))
        .px_3()
        .rounded_md()
        .accessibility_label("文件")
        .child(div().text_sm().text_color(theme.primary_foreground).child("文件"))
}
