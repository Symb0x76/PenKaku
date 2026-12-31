//! 局部重写: re-draw only the selected characters' strokes on their page, for ink skips or
//! faint strokes on the current sheet. A transient job like 落笔校准: it never changes the
//! document, resume break point or sheet-change flow.

use std::ops::Range;

use penkaku_core::profile::{BLACK, Rgb};
use penkaku_output as gcode;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use super::PenKakuApp;
use crate::state::AppState;

impl PenKakuApp {
    /// Ribbon / page menu: build the selected strokes' subset job, confirm, then run it.
    pub(crate) fn open_local_rewrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dev = self.device.read(cx);
        if dev.connected.is_none() || dev.busy() {
            window.push_notification(Notification::warning("请先连接设备，并等当前任务结束再局部重写"), cx);
            return;
        }
        let sel = self.doc.read(cx).doc().selection();
        if sel.is_empty() {
            window.push_notification(Notification::warning("请先选中要重写的文字（墨迹淡或断墨的部分）"), cx);
            return;
        }
        let page_ix = {
            let view = self.doc.read(cx);
            let chars = view.doc().chars();
            let layout = view.layout_doc();
            let mut page: Option<usize> = None;
            for i in sel.clone() {
                if chars.get(i).is_none_or(|c| c.is_whitespace()) {
                    continue;
                }
                let Some(b) = layout.boxes.get(i) else { continue };
                match page {
                    None => page = Some(b.page),
                    Some(p) if p != b.page => {
                        window.push_notification(Notification::warning("选区跨越多页；请只选中同一页内的文字再局部重写"), cx);
                        return;
                    }
                    _ => {}
                }
            }
            let Some(p) = page else {
                window.push_notification(Notification::warning("选中的内容没有可重写的笔画"), cx);
                return;
            };
            p
        };
        let written = self.written_pages(cx);
        let Some(w) = written.get(page_ix) else { return };
        let Some((sub, n_chars, n_strokes)) = selected_written(w, &sel) else {
            window.push_notification(Notification::warning("选中的内容没有可重写的笔画"), cx);
            return;
        };
        let profile = cx.global::<AppState>().settings.device.profile.clone();
        let code = gcode::emit_written(&sub, &profile);
        let (job, meta) = self.page_job(page_ix, code, &sub.page.stroke_chars, cx);
        let app = cx.entity();
        window.open_alert_dialog(cx, move |a, _w, _cx| {
            let (app, job, meta) = (app.clone(), job.clone(), meta.clone());
            a.title("局部重写选中的文字？")
                .description(format!(
                    "将只重写第 {} 页选中的 {} 个字（{} 笔），其余内容不动。请确认纸张没有移动、笔已装好，并且当前原点仍是书写这一页时的原点；否则会重写到错误位置。",
                    page_ix + 1,
                    n_chars,
                    n_strokes
                ))
                .confirm()
                .ok_text("开始重写")
                .on_ok(move |_, w, cx| {
                    let ready = {
                        let dev = app.read(cx).device.read(cx);
                        dev.connected.is_some() && !dev.busy()
                    };
                    if !ready {
                        w.push_notification(Notification::warning("请先连接设备，并等当前任务结束"), cx);
                        return true;
                    }
                    let job = job.clone();
                    let meta = meta.clone();
                    app.update(cx, |t, cx| {
                        t.show_device_pane();
                        t.resume.job_started(Some(meta));
                        t.device.update(cx, |d, cx| d.run_local_rewrite(page_ix, job, cx));
                        cx.notify();
                    });
                    true
                })
        });
    }
}

/// The strokes of `w` whose chars lie in `sel`, with pens / press remapped to the subset.
/// Returns the subset Written plus (distinct chars, strokes); `None` when nothing is selected.
fn selected_written(w: &gcode::Written, sel: &Range<usize>) -> Option<(gcode::Written, usize, usize)> {
    let keep: Vec<usize> = (0..w.page.strokes.len()).filter(|&k| w.page.stroke_chars.get(k).is_some_and(|c| sel.contains(c))).collect();
    if keep.is_empty() {
        return None;
    }
    let mut hit_chars = std::collections::BTreeSet::new();
    for &k in &keep {
        if let Some(&c) = w.page.stroke_chars.get(k) {
            hit_chars.insert(c);
        }
    }
    let mut page = w.page.clone();
    page.strokes = keep.iter().map(|&k| w.page.strokes[k].clone()).collect();
    page.stroke_chars = keep.iter().map(|&k| w.page.stroke_chars[k]).collect();
    let pens = if w.pens.is_empty() {
        Vec::new()
    } else {
        let mut pens: Vec<(usize, Rgb)> = Vec::new();
        let mut prev: Option<Rgb> = None;
        for (i, &k) in keep.iter().enumerate() {
            let colour = w.pens.iter().rev().find(|p| p.0 <= k).map_or(BLACK, |p| p.1);
            if prev != Some(colour) {
                pens.push((i, colour));
                prev = Some(colour);
            }
        }
        pens
    };
    let press = if w.press.is_empty() { Vec::new() } else { keep.iter().map(|&k| w.press.get(k).copied().unwrap_or(0.0)).collect() };
    Some((gcode::Written { page, pens, press }, hit_chars.len(), keep.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use penkaku_core::layout::Page;

    #[core::prelude::v1::test]
    fn selection_subset_keeps_strokes_pens_and_press() {
        let w = gcode::Written {
            page: Page { strokes: vec![vec![(0.0, 0.0)], vec![(1.0, 0.0)], vec![(2.0, 0.0)]], stroke_chars: vec![0, 1, 2], ..Default::default() },
            pens: vec![(0, BLACK), (1, [255, 0, 0]), (2, BLACK)],
            press: vec![0.0, 1.0, 0.0],
        };
        let (sub, chars, strokes) = selected_written(&w, &(1..3)).expect("chars 1 and 2");
        assert_eq!((chars, strokes), (2, 2));
        assert_eq!(sub.page.stroke_chars, vec![1, 2]);
        assert_eq!(sub.page.strokes.len(), 2);
        assert_eq!(sub.pens, vec![(0, [255, 0, 0]), (1, BLACK)]);
        assert_eq!(sub.press, vec![1.0, 0.0]);
        assert!(selected_written(&w, &(5..6)).is_none());
    }
}
