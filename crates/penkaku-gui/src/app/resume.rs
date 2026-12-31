//! 断点续写: continue a page from a chosen character. The user selects the first character that
//! was not written yet (or keeps the one remembered from the last interrupted job) and presses
//! 开始续写; the page is re-emitted from that character's first stroke, byte-identical to the
//! uninterrupted tail, then the following pages run as usual.

use penkaku_output as gcode;
use penkaku_device::device::{Event as DevEvent, JobOutcome, PLANNER_DEPTH};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::PenKakuApp;
use crate::state::AppState;

/// What a running job's lines mean, to name the character where it stopped.
#[derive(Clone)]
pub(super) struct JobMeta {
    page: usize,
    /// The stable character ID at each stroke's first G-code line. A stroke
    /// without a matching character retains its position in the map.
    strokes: Vec<(usize, Option<u64>)>,
}

impl JobMeta {
    pub(super) fn new(page: usize, lines: &[usize], stroke_chars: &[usize], ids: &[u64]) -> Self {
        let strokes = lines.iter().enumerate().map(|(i, &line)| {
            let id = stroke_chars.get(i).and_then(|&c| ids.get(c)).copied();
            (line, id)
        }).collect();
        Self { page, strokes }
    }

    fn char_id(&self, page: usize, line: usize) -> Option<u64> {
        if page != self.page {
            return None;
        }
        let k = self.strokes.partition_point(|&(start, _)| start <= line).saturating_sub(1);
        self.strokes.get(k)?.1
    }
}

#[derive(Default)]
pub(crate) struct Resume {
    /// The 断点续写 card is shown in the task pane.
    pub open: bool,
    meta: Option<JobMeta>,
    /// Character the last interrupted job would continue from.
    break_id: Option<u64>,
}

/// Why 开始续写 can't run, or the character index it would start from.
enum Pick {
    None,
    Bad(&'static str),
    At(usize),
}

impl Resume {
    pub(super) fn job_started(&mut self, meta: Option<JobMeta>) {
        self.meta = meta;
    }

    /// Character id being written at progress line `line` of document page `page`.
    pub(crate) fn writing_char_id(&self, page: usize, line: usize) -> Option<u64> {
        self.meta.as_ref()?.char_id(page, line)
    }

    /// Forget the running job's line map (after a transient 局部重写 job).
    pub(crate) fn clear_meta(&mut self) {
        self.meta = None;
    }

    /// Watch device events for the break point. Returns the character the job will continue
    /// from after a reconnect (for the toast).
    pub fn observe(&mut self, ev: &DevEvent, chars: &[char], ids: &[u64]) -> Option<char> {
        let meta = self.meta.as_ref()?;
        let id = match ev {
            // `line` is the pen-up before the stroke the actor resumes with.
            DevEvent::Recovered { page, line, .. } => meta.char_id(*page, line + 1),
            // Up to a planner's worth of acked lines may not have been drawn.
            DevEvent::JobEnded { outcome: JobOutcome::Stopped | JobOutcome::Failed(_), page, line } => {
                meta.char_id(*page, line.saturating_sub(PLANNER_DEPTH))
            }
            DevEvent::JobEnded { outcome: JobOutcome::Done, .. } => {
                (self.meta, self.break_id) = (None, None);
                return None;
            }
            _ => return None,
        }?;
        self.break_id = Some(id);
        ids.iter().position(|&i| i == id).map(|i| chars[i])
    }
}

impl PenKakuApp {
    /// 从这里断点续写 (page menu): the char at the caret becomes the pick, unless one is selected.
    pub(crate) fn resume_here(&mut self, cx: &mut Context<Self>) {
        self.doc.update(cx, |d, cx| {
            let doc = d.doc();
            if doc.selection().is_empty() && doc.caret() < doc.len() {
                let i = doc.caret();
                d.select(i..i + 1, cx);
            }
        });
        self.open_resume(cx);
    }

    pub(crate) fn open_resume(&mut self, cx: &mut Context<Self>) {
        self.resume.open = true;
        self.show_device_pane();
        cx.notify();
    }

    fn resume_pick(&self, cx: &App) -> Pick {
        let doc = self.doc.read(cx).doc();
        let sel = doc.selection();
        let i = match sel.len() {
            0 => match self.resume.break_id.and_then(|id| doc.ids().iter().position(|&x| x == id)) {
                Some(i) => i,
                None => return Pick::None,
            },
            1 => sel.start,
            _ => return Pick::Bad("请选中待续写区文本中第一个字符，不要选中多个"),
        };
        if doc.chars()[i].is_whitespace() {
            return Pick::Bad("请选中有内容的字符，不要选中空格");
        }
        Pick::At(i)
    }

    pub(crate) fn start_resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Pick::At(i) = self.resume_pick(cx) else { return };
        self.start_from(i, window, cx);
    }

    /// 从此处开始书写 (page menu): confirm, then write from the first non-space char at the
    /// right-clicked spot (the selection's start) to the end of the document.
    pub(crate) fn write_from_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (i, ch) = {
            let doc = self.doc.read(cx).doc();
            let sel = doc.selection();
            let mut i = if sel.is_empty() { doc.caret() } else { sel.start };
            while i < doc.len() && doc.chars()[i].is_whitespace() {
                i += 1;
            }
            (i, doc.chars().get(i).copied())
        };
        let Some(ch) = ch else {
            window.push_notification(Notification::warning("此处之后没有可书写的内容"), cx);
            return;
        };
        let layout = self.doc.read(cx).document();
        let Some(page) = layout.boxes.get(i).map(|b| b.page) else { return };
        let app = cx.entity();
        window.open_alert_dialog(cx, move |a, _w, _cx| {
            let app = app.clone();
            a.title(format!("从「{ch}」开始书写？"))
                .description(format!("从第 {} 页的「{ch}」写到本页末尾，之前的内容跳过；写完后换纸，再选下一页书写。请确认纸张已放好、笔已装好，起点为当前原点。", page + 1))
                .confirm()
                .ok_text("开始")
                .on_ok(move |_, w, cx| {
                    app.update(cx, |t, cx| t.start_from(i, w, cx));
                    true
                })
        });
    }

    /// Write from char `i` (its first stroke) to the end of its page; the next page follows the
    /// usual 换纸 → 书写 flow.
    fn start_from(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let device = self.device.read(cx);
        if device.connected.is_none() || device.busy() {
            window.push_notification(Notification::warning("请先连接串口或先等待无书写任务时再书写"), cx);
            return;
        }
        let layout = self.doc.read(cx).document();
        let Some(page_ix) = layout.boxes.get(i).map(|b| b.page) else { return };
        let written = self.written_pages(cx);
        let Some(page) = written.get(page_ix) else { return };
        let k = page.page.first_stroke_from(i);
        let profile = &cx.global::<AppState>().settings.device.profile;
        let code = gcode::emit_written(page, profile).from_stroke(k);
        let chars = page.page.stroke_chars.get(k..).unwrap_or_default();
        self.resume.open = false;
        self.stream_page(page_ix, code, chars, cx);
    }

    /// The 断点续写 card at the top of the task pane.
    pub(crate) fn resume_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        let pick = self.resume_pick(cx);
        let doc = self.doc.read(cx).doc();
        let (label, problem) = match pick {
            Pick::None => ("未选中".to_string(), None),
            Pick::Bad(m) => ("未选中".to_string(), Some(m)),
            Pick::At(i) => (format!("「{}」", doc.chars()[i]), None),
        };
        let ready = matches!(pick, Pick::At(_));
        v_flex()
            .gap_1()
            .p_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("断点续写"))
                    .child(Button::new("resume-close").ghost().xsmall().label("关闭").on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                        t.resume.open = false;
                        cx.notify();
                    }))),
            )
            .child(h_flex().gap_1().text_sm().child("续写起始字符：").child(div().font_weight(FontWeight::SEMIBOLD).child(label)))
            .child(div().text_xs().text_color(muted).child("提示：请选中续写的起始字符，然后点击开始"))
            .when_some(problem, |el, m| el.child(div().text_xs().text_color(warn).child(m)))
            .child(div().text_xs().text_color(warn).child("注意：请保证已经设置过原点（纸张移动过就先点动到原点并「设为原点」）"))
            .child(
                Button::new("resume-start")
                    .small()
                    .primary()
                    .label("开始续写")
                    .disabled(!ready)
                    .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.start_resume(w, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn resumed_page_keeps_unmapped_strokes_and_original_ids() {
        let meta = JobMeta::new(3, &[1, 4, 8], &[2, usize::MAX, 1], &[10, 11, 12]);
        assert_eq!(meta.char_id(3, 0), Some(12));
        assert_eq!(meta.char_id(3, 4), None);
        assert_eq!(meta.char_id(3, 8), Some(11));
        assert_eq!(meta.char_id(4, 1), None);
        assert_eq!(JobMeta::new(3, &[], &[], &[]).char_id(3, 0), None);
    }

    #[core::prelude::v1::test]
    fn break_point_names_the_character() {
        // Page 2 of a job starting at page 2: strokes at lines 1, 6, 11 draw chars 0, 0, 3.
        let meta = JobMeta::new(2, &[1, 6, 11], &[0, 0, 3], &[10, 11, 12, 13]);
        assert_eq!(meta.char_id(2, 7), Some(10));
        assert_eq!(meta.char_id(2, 12), Some(13));
        assert_eq!(meta.char_id(2, 0), Some(10), "header line: first stroke");
        assert_eq!(meta.char_id(1, 7), None, "page outside the job");

        let mut r = Resume::default();
        r.job_started(Some(meta));
        let chars = ['a', 'b', 'c', 'd'];
        let ev = DevEvent::Recovered { page: 2, line: 10, rebooted: false };
        assert_eq!(r.observe(&ev, &chars, &[10, 11, 12, 13]), Some('d'));
        assert_eq!(r.break_id, Some(13));
        r.observe(&DevEvent::JobEnded { outcome: JobOutcome::Done, page: 2, line: 0 }, &chars, &[]);
        assert_eq!(r.break_id, None);
    }
}
