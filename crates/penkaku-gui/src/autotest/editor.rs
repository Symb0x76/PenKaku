//! IME input, editor commands, document navigation and rich-text round trips.

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use penkaku_doc::EditDoc;

use super::{Autotest, shot, wait};
use crate::state::AppState;
use crate::{app, doc_view, file_ops, fonts, import_ui};

impl Autotest {
    pub(super) async fn font_picker(&self, cx: &mut AsyncApp) {
        for _ in 0..50 {
            wait(cx, 100).await;
            if cx.update(|cx| {
                let st = cx.global::<AppState>();
                st.active_font.as_ref().is_some_and(|f| st.font_summaries.contains_key(&f.id))
            }) {
                break;
            }
        }
        let id = cx.update(|cx| {
            let st = cx.global::<AppState>();
            let font = st.active_font.as_ref();
            let chars = font.and_then(|f| st.font_summaries.get(&f.id)).map(|s| s.chars.iter().collect::<String>());
            println!("AUTOTEST_START editor_up={} chars={chars:?} local_fonts={}", self.app.read(cx).backstage.is_none(), st.fonts.list().len());
            font.map(|f| f.id)
        });
        let _ = cx.update_window(self.window, |_, window, cx| self.app.update(cx, |a, cx| a.open_fonts(window, cx)));
        wait(cx, 300).await;
        if let Some(id) = id {
            let _ = cx.update_window(self.window, |_, window, cx| fonts::CharacterList::open(id, window, cx));
            wait(cx, 300).await;
            let _ = cx.update_window(self.window, |_, window, cx| window.close_dialog(cx));
        }
        let _ = cx.update_window(self.window, |_, window, cx| window.close_dialog(cx));
        wait(cx, 200).await;
    }

    pub(super) async fn ime_and_editing(&self, cx: &mut AsyncApp) {
        // The fixture font has 你 好 A . ; 写 is deliberately missing.
        let mut steps = Vec::new();
        let _ = cx.update_window(self.window, |_, window, cx| {
            let doc = self.app.read(cx).doc.clone();
            doc.update(cx, |d, cx| {
                d.focus(window, cx);
                d.replace_doc(EditDoc::from_text(""), cx);
                // Pinyin composition, then commit (what Microsoft Pinyin does).
                d.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                d.replace_and_mark_text_in_range(None, "你", Some(1..1), window, cx);
                d.replace_text_in_range(None, "你", window, cx);
                d.replace_text_in_range(None, &format!("好 A.写\n{}", "你好".repeat(400)), window, cx);
                steps.push(format!("typed={}", d.doc().len()));
            });
        });
        // Editor actions through the real dispatch path (same as key bindings). Dispatch is
        // deferred to the next effect cycle and routed via the focused node of the rendered
        // frame, so wait a frame before dispatching and before reading the result.
        let head = |cx: &mut App| self.app.read(cx).doc.read(cx).doc().chars().iter().take(4).collect::<String>();
        wait(cx, 300).await;
        self.dispatch(
            cx,
            vec![Box::new(doc_view::DocStart), Box::new(doc_view::SelectRight), Box::new(doc_view::SelectRight), Box::new(doc_view::Delete)],
        );
        wait(cx, 300).await;
        steps.push(format!("after_delete={:?}", cx.update(head)));
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        steps.push(format!("after_undo={:?}", cx.update(head)));
        self.dispatch(cx, vec![Box::new(doc_view::DocEnd)]);
        wait(cx, 800).await;
        cx.update(|cx| {
            let st = cx.global::<AppState>();
            let d = self.app.read(cx).doc.read(cx);
            let doc = d.document();
            let export = std::env::temp_dir().join("chixie-autotest.gcode");
            let files = file_ops::export_files(&self.app.read(cx).written_pages(cx), &st.settings.device.profile, &export).map(|f| f.len()).unwrap_or(0);
            println!(
                "AUTOTEST active_font={:?} {} chars={} caret={} caret_page={} pages={} strokes={} missing={:?} bounds={:?} exported_files={}",
                st.active_font.as_ref().map(|f| f.name.clone()),
                steps.join(" "),
                d.doc().len(),
                d.doc().caret(),
                d.caret_page(),
                doc.pages.len(),
                doc.stroke_count(),
                doc.missing,
                doc.bounds(),
                files,
            );
        });
    }

    pub(super) async fn navigation(&self, cx: &mut AsyncApp) {
        // 导航 pane: 缺字 lists every missing char, 搜索 takes the selection; the mini toolbar.
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| a.open_nav(app::NavTabPub::Missing, window, cx));
        });
        wait(cx, 400).await;
        shot("NAV_MISSING");
        wait(cx, 2500).await;
        let _ = cx.update_window(self.window, |_, window, cx| {
            let doc = self.app.read(cx).doc.clone();
            doc.update(cx, |d, cx| {
                d.select(0..2, cx);
                d.set_mini_open(true, cx);
            });
            self.app.update(cx, |a, cx| a.open_nav(app::NavTabPub::Search, window, cx));
        });
        wait(cx, 400).await;
        cx.update(|cx| {
            let a = self.app.read(cx);
            let d = a.doc.read(cx);
            println!(
                "AUTOTEST_NAV open={} missing_at={} search_hits={} mini={}",
                a.nav_open(),
                d.document().missing_at.len(),
                a.nav_hit_count(cx),
                d.mini_open(),
            );
        });
        shot("NAV_SEARCH");
        wait(cx, 2500).await;
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| a.close_nav(window, cx));
            let doc = self.app.read(cx).doc.clone();
            doc.update(cx, |d, cx| {
                d.set_mini_open(false, cx);
                let end = d.doc().len();
                d.select(end..end, cx);
            });
        });
    }

    pub(super) async fn docx_and_typesetting(&self, cx: &mut AsyncApp) {
        // DOCX: save the edited document and open it again; text, ids and seed must survive.
        cx.update(|cx| {
            let d = self.app.read(cx).doc.read(cx).doc().clone();
            let p = std::env::temp_dir().join("chixie-autotest.docx");
            let back = file_ops::save(&p, &d, 4242, &[]).and_then(|()| file_ops::open(&p));
            let same = back.as_ref().is_ok_and(|l| l.doc.text() == d.text() && l.doc.ids() == d.ids() && l.seed == Some(4242));
            println!("AUTOTEST_DOCX round_trip={same}");
        });
        // Typesetting through the editor's own actions: Tab indent, right align, half space;
        // then put the document back so the steps below see the same text.
        let before = cx.update(|cx| self.app.read(cx).doc.read(cx).doc().clone());
        self.dispatch(cx, vec![Box::new(doc_view::DocStart), Box::new(doc_view::ToggleIndent), Box::new(doc_view::AlignRight), Box::new(doc_view::HalfSpace)]);
        wait(cx, 300).await;
        cx.update(|cx| {
            let width = cx.global::<AppState>().settings.page.writable().0;
            let d = self.app.read(cx).doc.read(cx);
            let (laid, ed) = (d.document(), d.doc());
            let p0 = ed.document().paras()[0];
            let right = laid.boxes.iter().zip(ed.chars()).filter(|(b, c)| b.line == 0 && !c.is_whitespace()).map(|(b, _)| b.x1).fold(f32::MIN, f32::max);
            println!(
                "AUTOTEST_TYPESET align={:?} indent={} half_space={} right_at_margin={} punct_issues={}",
                p0.align,
                p0.first_indent.is_some_and(|w| (15.5..=17.0).contains(&w)),
                ed.text().contains(penkaku_core::layout::HALF_SPACE),
                (right - width).abs() < 0.5,
                laid.punct_issues.len(),
            );
        });
        cx.update(|cx| self.app.read(cx).doc.clone().update(cx, |v, cx| v.replace_doc(before, cx)));
    }

    pub(super) async fn rich_text(&self, cx: &mut AsyncApp) {
        // 下划线 adds one stroke; our own copy pastes with its formats; 全部替换 keeps
        // the other chars' ids; a GB18030 .txt imports; the pages export as PDF. All undone after.
        wait(cx, 300).await;
        let text_before = cx.update(|cx| self.app.read(cx).doc.read(cx).doc().text());
        let _ = cx.update_window(self.window, |_, window, cx| {
            let focus = self.app.read(cx).doc.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        let strokes0 = |cx: &mut App| self.app.read(cx).doc.read(cx).document().pages.first().map_or(0, |p| p.strokes.len());
        self.dispatch(cx, vec![Box::new(doc_view::DocStart), Box::new(doc_view::SelectRight)]);
        wait(cx, 300).await;
        let n0 = cx.update(strokes0);
        self.dispatch(cx, vec![Box::new(doc_view::ToggleUnderline)]);
        wait(cx, 300).await;
        let underline = cx.update(|cx| strokes0(cx) == n0 + 1 && self.app.read(cx).doc.read(cx).doc().document().attrs(0).underline);
        self.dispatch(cx, vec![Box::new(doc_view::Copy), Box::new(doc_view::DocEnd), Box::new(doc_view::Paste)]);
        wait(cx, 300).await;
        let paste = cx.update(|cx| {
            let d = self.app.read(cx).doc.read(cx).doc();
            let n = d.len();
            n > 1 && d.chars()[n - 1] == d.chars()[0] && d.document().attrs(n - 1).underline
        });
        self.dispatch(cx, vec![Box::new(doc_view::Undo), Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        let replace = cx.update(|cx| {
            let view = self.app.read(cx).doc.clone();
            let (text0, ids0) = {
                let d = view.read(cx).doc();
                (d.chars().to_vec(), d.ids().to_vec())
            };
            let Some(&c) = text0.iter().find(|c| !c.is_whitespace()) else { return false };
            let hits = view.read(cx).doc().find_all(&c.to_string(), penkaku_doc::FindOpts::default());
            let n = hits.len();
            view.update(cx, |v, cx| v.replace_ranges(hits.into_iter().map(|r| (r, "Ж".to_string())).collect(), cx));
            let d = view.read(cx).doc();
            let kept: Vec<u64> = d.chars().iter().zip(d.ids()).filter(|(ch, _)| **ch != 'Ж').map(|(_, id)| *id).collect();
            let expect: Vec<u64> = text0.iter().zip(&ids0).filter(|(ch, _)| **ch != c).map(|(_, id)| *id).collect();
            n > 0 && kept == expect && d.chars().iter().filter(|&&ch| ch == 'Ж').count() == n
        });
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        let import = cx.update(|cx| {
            let p = std::env::temp_dir().join("chixie-autotest-import.txt");
            // 你好 in GB18030.
            let _ = std::fs::write(&p, [0xC4, 0xE3, 0xBA, 0xC3]);
            match import_ui::read_import(&p, false) {
                Ok(import_ui::ImportSource::Chars(c)) => {
                    let view = self.app.read(cx).doc.clone();
                    view.update(cx, |v, cx| v.import_chars(c, penkaku_doc::import::ImportMode::Append, cx));
                    view.read(cx).doc().text().ends_with("你好")
                }
                _ => false,
            }
        });
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        let (pdf, restored) = cx.update(|cx| {
            let a = self.app.read(cx);
            let pages = a.doc.read(cx).document().pages.len();
            let pdf = a.pdf_bytes(cx).ok().and_then(|b| penkaku_import::pdf::text(&b).ok()).is_some_and(|t| t.len() == pages);
            (pdf, a.doc.read(cx).doc().text() == text_before)
        });
        println!("AUTOTEST_FORMAT underline={underline} paste={paste} replace_keeps_ids={replace} import_txt={import} pdf={pdf} restored={restored}");
    }
}
