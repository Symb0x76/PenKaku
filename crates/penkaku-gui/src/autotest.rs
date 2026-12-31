//! Scripted GUI checks for PENKAKU_AUTOTEST. Each step uses the same window and
//! document, so the order matters. CI checks the AUTOTEST lines on stdout.

mod device;
mod documents;
mod editor;
mod layout;
mod library;

use std::io::Write as _;
use std::time::Duration;

use gpui_kit::*;

use crate::app::PenKakuApp;

struct Autotest {
    window: AnyWindowHandle,
    app: Entity<PenKakuApp>,
}

pub(super) fn run(window: AnyWindowHandle, app: Entity<PenKakuApp>, cx: &mut App) {
    let test = Autotest { window, app };
    cx.spawn(async move |cx| {
        test.font_picker(cx).await;
        test.ime_and_editing(cx).await;
        test.navigation(cx).await;
        test.docx_and_typesetting(cx).await;

        test.write_pages(cx).await;
        test.patrol_and_resume(cx).await;
        test.device_settings(cx).await;

        test.templates_and_backstage(cx).await;
        test.handwriting(cx).await;
        test.pen_output(cx).await;
        test.rich_text(cx).await;
        test.long_document(cx).await;

        test.table_form(cx).await;
        test.inline_table_and_diagram(cx).await;
        test.pictures(cx).await;
        test.detect_forms(cx);
        Autotest::template_library(cx);
        test.font_library(cx).await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

impl Autotest {
    /// Actions reach the focused node on the next effect cycle, just like key bindings.
    fn dispatch(&self, cx: &mut AsyncApp, actions: Vec<Box<dyn Action>>) {
        let _ = cx.update_window(self.window, |_, window, cx| {
            for action in actions {
                window.dispatch_action(action, cx);
            }
        });
    }
}

async fn wait(cx: &AsyncApp, ms: u64) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

/// Tell the external screenshot script which frame to capture.
fn shot(name: &str) {
    println!("SHOT_{name}");
    let _ = std::io::stdout().flush();
}
