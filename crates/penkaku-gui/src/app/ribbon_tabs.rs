//! Ribbon tab bodies. One `#[inline(never)]` fn per tab: element builders are large values, and
//! one function holding every tab's temporaries overflowed the 1 MB debug main-thread stack.

mod device;
mod home;
mod layout;
mod style;
mod view;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::PenKakuApp;
use crate::doc_view::DocView;
use crate::ribbon::small;

/// Click handler that runs an editor action with focus handed back to the page (so ribbon
/// buttons behave exactly like their shortcuts).
pub fn editor_action(doc: Entity<DocView>, a: Box<dyn Action>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        let focus = doc.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.dispatch_action(a.boxed_clone(), cx);
    }
}

impl PenKakuApp {
    pub(super) fn ribbon_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let body = match self.tab {
            0 => self.tab_home(cx),
            1 => self.tab_layout(cx),
            2 => self.tab_style(cx),
            3 => self.tab_device(cx),
            _ => self.tab_view(cx),
        };
        // Wider tabs (especially with the contextual table tools on 开始) scroll horizontally
        // instead of clipping the right-hand groups.
        h_flex().id("ribbon-body").h_full().px_1().overflow_x_scroll().child(body).into_any_element()
    }

    /// 第 X / N 页 ▾: which page 书写 writes.
    fn page_pick(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let (page, pages) = (self.write_page(cx), self.doc.read(cx).layout_doc().pages.len().max(1));
        let this = cx.entity().downgrade();
        small(id, format!("第 {} / {pages} 页", page + 1), IconName::File)
            .dropdown_caret(true)
            .tooltip("选择要书写的页")
            .dropdown_menu(move |m, _w, _cx| {
                (0..pages).fold(m, |m, k| {
                    let this = this.clone();
                    m.item(PopupMenuItem::new(format!("第 {} 页", k + 1)).checked(k == page).on_click(move |_, _w, cx| {
                        let _ = this.update(cx, |t, cx| t.goto_page(k, cx));
                    }))
                })
            })
            .into_any_element()
    }

    fn toggle_device_pane(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.show_pane {
            self.show_pane = false;
        } else {
            self.show_device_pane();
        }
        cx.notify();
    }
}
