//! Page templates, handwriting effects, pen output and long-document timing.

use gpui_kit::*;

use super::{Autotest, shot, wait};
use crate::state::AppState;
use crate::{app, doc_view, perf};

impl Autotest {
    pub(super) async fn templates_and_backstage(&self, cx: &mut AsyncApp) {
        // Templates: ruled paper, then the composition grid; guides never reach the G-code.
        for name in ["信纸 22 行", "作文格 20×20"] {
            cx.update(|cx| {
                self.app.update(cx, |a, cx| {
                    a.tab = 1;
                    a.show_pane = false;
                    a.apply_template(Some(name.to_string()), cx);
                })
            });
            wait(cx, 400).await;
            cx.update(|cx| {
                let st = cx.global::<AppState>();
                let doc = self.app.read(cx).doc.read(cx).document();
                let profile = &st.settings.device.profile;
                let gcode: String = doc.pages.iter().map(|p| penkaku_output::emit(p, profile)).collect();
                let guides_in_gcode = doc.pages[0].guides.iter().any(|g| gcode.contains(&format!("X{:.3} Y{:.3}", g.a.0, g.a.1)));
                println!(
                    "AUTOTEST_TEMPLATE name={name:?} active={:?} paper={:?} pages={} lines_p0={} guides_p0={} strokes={} guides_in_gcode={guides_in_gcode}",
                    st.settings.page.template,
                    st.settings.page.paper,
                    doc.pages.len(),
                    doc.lines.iter().filter(|l| l.page == 0).count(),
                    doc.pages[0].guides.len(),
                    doc.stroke_count(),
                );
            });
            shot(if name.starts_with('信') { "RULED" } else { "GRID" });
            wait(cx, 2500).await;
        }
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| a.open_backstage(app::Stage::Templates, window, cx));
        });
        shot("BACKSTAGE");
        wait(cx, 2500).await;
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| a.open_backstage(app::Stage::New, window, cx));
        });
        shot("NEW");
        wait(cx, 2500).await;
        let closed = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| {
                a.close_backstage(window, cx);
                a.backstage.is_none()
            })
        });
        println!("AUTOTEST_BACKSTAGE closed={closed:?}");
    }

    pub(super) async fn handwriting(&self, cx: &mut AsyncApp) {
        // Effects: 字符微调 moves exactly the selected character and undo puts it back; 书写优化
        // (简化路径) never adds G-code lines.
        // Ink of the selected character (wherever the caret was left).
        let ink0 = |cx: &mut App| -> Vec<(f32, f32)> {
            let v = self.app.read(cx).doc.read(cx);
            let (c, d) = (v.doc().selection().start, v.document());
            d.pages.iter().flat_map(|p| p.strokes.iter().zip(&p.stroke_chars)).filter(|(_, k)| **k == c).flat_map(|(s, _)| s.clone()).collect()
        };
        // The backstage test left focus elsewhere; the keys below go to the page.
        let _ = cx.update_window(self.window, |_, window, cx| {
            let focus = self.app.read(cx).doc.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        self.dispatch(cx, vec![Box::new(doc_view::DocStart), Box::new(doc_view::SelectRight)]);
        wait(cx, 300).await;
        // (Undo restores the selection too, so the same character is measured after it.)
        let before = cx.update(ink0);
        cx.update(|cx| self.app.read(cx).doc.clone().update(cx, |d, cx| d.tune(|t| t.dx_mm += 0.2, false, cx)));
        wait(cx, 300).await;
        let after = cx.update(ink0);
        let tuned = !before.is_empty() && before.iter().zip(&after).all(|(a, b)| (b.0 - a.0 - 0.2).abs() < 1e-3 && (b.1 - a.1).abs() < 1e-3);
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        let undone = cx.update(ink0) == before;
        // 字符微调 card: the preview has the character's strokes, its font is found, and A+
        // grows its 字号 by 5 %.
        let (preview, font_key, size0) = cx.update(|cx| {
            let v = self.app.read(cx).doc.read(cx);
            (!v.selected_strokes().is_empty(), v.selected_font_key(cx).is_some(), v.format_state(cx).size)
        });
        cx.update(|cx| self.app.read(cx).doc.clone().update(cx, |d, cx| d.scale_run_size(1.05, cx)));
        wait(cx, 300).await;
        let size1 = cx.update(|cx| self.app.read(cx).doc.read(cx).format_state(cx).size);
        let bigger = matches!((size0, size1), (Some(a), Some(b)) if (b / a - 1.05).abs() < 1e-3);
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        wait(cx, 300).await;
        println!("AUTOTEST_TUNE preview={preview} font_key={font_key} bigger={bigger}");
        let route_ok = cx.update(|cx| {
            let d = self.app.read(cx).doc.read(cx).document();
            let mut prof = cx.global::<AppState>().settings.device.profile.clone();
            let plain = d.pages.first().map(|p| penkaku_output::emit(p, &prof).lines().count()).unwrap_or(0);
            prof.route = penkaku_core::path::RouteImprove { mode: penkaku_core::path::RouteMode::Simplify, value: 0.02 };
            let simplified = d.pages.first().map(|p| penkaku_output::emit(p, &prof).lines().count()).unwrap_or(0);
            plain > 0 && simplified <= plain
        });
        println!("AUTOTEST_EFFECTS tuned={tuned} undo={undone} route={route_ok}");
    }

    pub(super) async fn pen_output(&self, cx: &mut AsyncApp) {
        // Output: the selected character in red → two pen runs with 多色绘制; 弓字型 reverses the
        // second row (ruled paper: ChiXie3 leaves 作文格 rows alone); 旋转180° mirrors about the
        // frame centre. Settings and text are put back.
        cx.update(|cx| self.app.update(cx, |a, cx| a.apply_template(Some("信纸 22 行".to_string()), cx)));
        wait(cx, 400).await;
        cx.update(|cx| self.app.read(cx).doc.clone().update(cx, |d, cx| d.set_colour(Some([255, 0, 0]), cx)));
        wait(cx, 300).await;
        let saved = cx.update(|cx| cx.global::<AppState>().settings.clone());
        let output = cx.update(|cx| {
            let st = cx.global_mut::<AppState>();
            st.settings.page.multicolour = true;
            let a = self.app.read(cx);
            let layout = a.doc.read(cx).document();
            let pens = a.written_pages(cx).first().map_or(0, |w| w.pens.len());
            let st = cx.global_mut::<AppState>();
            (st.settings.page.multicolour, st.settings.device.profile.path_plan) = (false, penkaku_core::profile::PathPlan::Serpentine);
            // Row 2 of page 0 (the second line with ink): written right to left.
            let w = self.app.read(cx).written_pages(cx).remove(0).page;
            let mut rows: Vec<usize> = layout.pages[0].stroke_chars.iter().map(|&c| layout.boxes[c].line).collect();
            rows.dedup();
            let row = rows.get(1).copied();
            let inked: Vec<usize> = row.map(|r| layout.pages[0].stroke_chars.iter().copied().filter(|&c| layout.boxes[c].line == r).collect()).unwrap_or_default();
            let mut order: Vec<usize> = w.stroke_chars.iter().copied().filter(|c| inked.contains(c)).collect();
            order.dedup();
            let serpentine = order.len() > 1 && order.windows(2).all(|p| p[0] > p[1]);
            let st = cx.global_mut::<AppState>();
            (st.settings.device.profile.path_plan, st.settings.page.rotation) = (penkaku_core::profile::PathPlan::Raster, penkaku_core::profile::PageRotation::All180);
            let (fw, fh) = cx.global::<AppState>().settings.page.writable();
            let turned = self.app.read(cx).written_pages(cx).remove(0).page;
            let (a0, b0) = (layout.pages[0].strokes[0][0], turned.strokes[0][0]);
            let rotated = (b0.0 - (fw - a0.0)).abs() < 1e-3 && (b0.1 - (-fh - a0.1)).abs() < 1e-3;
            (pens, serpentine, rotated)
        });
        cx.update(|cx| cx.global_mut::<AppState>().settings = saved);
        self.dispatch(cx, vec![Box::new(doc_view::Undo)]);
        println!("AUTOTEST_OUTPUT pens={} serpentine={} rotated={}", output.0, output.1, output.2);
    }

    pub(super) async fn long_document(&self, cx: &mut AsyncApp) {
        // A long styled document, ten keystrokes at the end, then scrolling.
        let style0 = cx.update(|cx| {
            let st = cx.global_mut::<AppState>();
            let old = st.settings.style.clone();
            let s = &mut st.settings.style;
            s.handwriting.enabled = true;
            (s.deformation.enabled, s.deformation.base, s.deformation.shape) = (true, true, true);
            old
        });
        let unit = ['你', '好', 'A', '你', '好', '.', ' '];
        let long: String = (0..8000).map(|i| if i % 300 == 299 { '\n' } else { unit[i % unit.len()] }).collect();
        let n0 = cx.update(|cx| self.app.read(cx).doc.read(cx).doc().len());
        let pages = cx.update(|cx| {
            let view = self.app.read(cx).doc.clone();
            view.update(cx, |v, cx| {
                let n = n0;
                v.replace_ranges(vec![(n..n, long)], cx);
                v.relayout_now(cx);
            });
            view.read(cx).document().pages.len()
        });
        wait(cx, 500).await;
        perf::reset();
        let mut relayout_max = 0f64;
        for _ in 0..10 {
            cx.update(|cx| {
                let view = self.app.read(cx).doc.clone();
                view.update(cx, |v, cx| {
                    let n = v.doc().len();
                    v.replace_ranges(vec![(n..n, "好".into())], cx);
                });
            });
            wait(cx, 80).await;
            relayout_max = relayout_max.max(perf::snapshot().0);
        }
        let type_paint = perf::snapshot().2;
        perf::reset();
        for k in 0..30 {
            cx.update(|cx| self.app.read(cx).doc.clone().update(cx, |v, cx| v.scroll_to(k as f32 * 400.0, cx)));
            wait(cx, 40).await;
        }
        let (_, _, scroll_paint, scroll_frames) = perf::snapshot();
        cx.update(|cx| {
            cx.global_mut::<AppState>().settings.style = style0;
            self.app.read(cx).doc.clone().update(cx, |v, cx| {
                let n = v.doc().len();
                v.replace_ranges(vec![(n0..n, String::new())], cx);
                v.scroll_to(0.0, cx);
                v.relayout_now(cx);
            });
        });
        // 中英文分开设置: English at 80 % gets a narrower box; Chinese boxes stay put.
        let script = cx.update(|cx| {
            let view = self.app.read(cx).doc.clone();
            let widths = |cx: &App| {
                let v = view.read(cx);
                let (chars, d) = (v.doc().chars().to_vec(), v.document());
                let w = |c: char| chars.iter().position(|&x| x == c).map(|i| d.boxes[i].x1 - d.boxes[i].x0);
                (w('A'), w('你'))
            };
            let before = widths(cx);
            cx.global_mut::<AppState>().settings.style.handwriting.english.scale_pct = 80.0;
            view.update(cx, |v, cx| v.relayout_now(cx));
            let after = widths(cx);
            cx.global_mut::<AppState>().settings.style.handwriting.english.scale_pct = 100.0;
            view.update(cx, |v, cx| v.relayout_now(cx));
            matches!((before, after), ((Some(a0), Some(z0)), (Some(a1), Some(z1))) if (a1 - 0.8 * a0).abs() < 0.05 && (z1 - z0).abs() < 1e-3)
        });
        println!("AUTOTEST_SCRIPT english_scaled={script}");
        println!("AUTOTEST_PERF pages={pages} relayout_ms={relayout_max:.1} type_paint_ms={type_paint:.1} scroll_paint_ms={scroll_paint:.1} scroll_frames={scroll_frames}");
    }
}
