//! Page preparation, plotter jobs, sheet changes and device event handling.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;
use penkaku_device::device::{Command as DevCommand, Event as DevEvent, Job, JobOutcome};
use penkaku_device::job::{self, PatrolMode};
use penkaku_output as gcode;

use super::{PenKakuApp, resume};
use crate::device::Notice;
use crate::state::AppState;

/// Plotter travel on the verified board ($130/$131 = 300 mm).
const TRAVEL_MM: f32 = 300.0;

/// 工作区巡边 / 绘制框架线 on the caret's page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageTool {
    /// Mode, and range: `true` = 模板框线区域, `false` = 实际书写区域.
    Patrol(PatrolMode, bool),
    Ruling,
}

impl PenKakuApp {
    pub(super) fn device_events(device_events: async_channel::Receiver<DevEvent>, window: &mut Window, cx: &Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = device_events.recv().await {
                if this.update_in(cx, |app, window, cx| app.on_device_event(ev, window, cx)).is_err() {
                    break;
                }
            }
        })
    }

    /// Every page as it is written (路径规划, 页面旋转, 书写原点 applied); the editor shows the
    /// layout itself.
    pub(crate) fn written_pages(&self, cx: &App) -> Vec<gcode::Written> {
        let settings = &cx.global::<AppState>().settings;
        let opts = gcode::OutputOptions::from_settings(settings);
        let view = self.doc.read(cx);
        let d = view.doc().document();
        let colours: Vec<_> = (0..view.doc().len()).map(|i| d.attrs(i).colour).collect();
        let (hw, ids) = (&settings.style.handwriting, view.doc().ids());
        let press: Vec<f32> = (0..view.doc().len()).map(|i| hw.press(d.attrs(i).weight, ids[i])).collect();
        gcode::plan_all(&view.document(), &colours, settings.page.multicolour, &opts).into_iter().map(|w| w.with_press(&press)).collect()
    }

    /// Patrol (pen up: straight away; it leaves no mark) or draw the ruling (confirmed first).
    pub(crate) fn start_tool(&mut self, tool: PageTool, window: &mut Window, cx: &mut Context<Self>) {
        if self.device.read(cx).busy() {
            window.push_notification(Notification::warning("当前有书写任务正在进行中，请先结束任务"), cx);
            return;
        }
        let here = self.write_page(cx);
        let written = self.written_pages(cx);
        let Some(page) = written.get(here).map(|w| &w.page) else { return };
        let profile = cx.global::<AppState>().settings.device.profile.clone();
        let (gcode, title) = match tool {
            PageTool::Patrol(mode, template) => {
                let area = if template { job::template_area(page) } else { job::written_area(page) };
                let Some(r) = area else {
                    let msg = if template { "该页没有模板框线，无法巡边" } else { "没有书写内容，无法巡边" };
                    window.push_notification(Notification::warning(msg), cx);
                    return;
                };
                (job::patrol(r, mode, &profile), (mode != PatrolMode::Up).then_some(format!("是否开始{}？（请确保已经设置过原点）", mode.label())))
            }
            PageTool::Ruling => {
                if page.guides.is_empty() {
                    window.push_notification(Notification::warning("该页没有模板框线可绘制"), cx);
                    return;
                }
                (job::ruling(&page.guides, &profile), Some("是否开始绘制页面框架线？".to_string()))
            }
        };
        self.show_device_pane();
        self.resume.job_started(None);
        let job = Job { pages: vec![gcode], first_page: here, ..Default::default() };
        let Some(title) = title else {
            self.device.update(cx, |d, cx| d.run(job, cx));
            return;
        };
        let device = self.device.clone();
        window.open_alert_dialog(cx, move |a, _w, _cx| {
            let (device, job) = (device.clone(), job.clone());
            a.title(title.clone()).description("笔会落在纸上。请确认纸张和原点。").confirm().ok_text("开始").on_ok(move |_, _w, cx| {
                device.update(cx, |d, cx| d.run(job.clone(), cx));
                true
            })
        });
    }

    /// The page 书写 writes: the one holding the caret (选页 moves the caret).
    pub(crate) fn write_page(&self, cx: &App) -> usize {
        let view = self.doc.read(cx);
        view.caret_page().min(view.layout_doc().pages.len().saturating_sub(1))
    }

    /// Put the caret at the start of page `k` and scroll there (选页).
    pub(crate) fn goto_page(&mut self, k: usize, cx: &mut Context<Self>) {
        let start = self.doc.read(cx).layout_doc().lines.iter().find(|l| l.page == k).map(|l| l.start);
        if let Some(i) = start {
            self.doc.update(cx, |d, cx| d.select(i..i, cx));
        }
        cx.notify();
    }

    /// 书写 (选页书写): confirm extents, then stream the selected page only. The pen returns to the
    /// origin after it, and the next page is selected for after the sheet change.
    pub(crate) fn start_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.device.read(cx).busy() {
            window.push_notification(Notification::warning("当前有书写任务正在进行中，请先结束任务"), cx);
            return;
        }
        let first = self.write_page(cx);
        let written = self.written_pages(cx);
        let Some(chosen) = written.get(first) else { return };
        let strokes = chosen.page.strokes.len();
        if strokes == 0 {
            window.push_notification(Notification::warning(format!("第 {} 页没有书写内容", first + 1)), cx);
            return;
        }
        let profile = cx.global::<AppState>().settings.device.profile.clone();
        let (w, h) = job::written_area(&chosen.page)
            .map(|(x0, y0, x1, y1)| (x1 - x0, y1 - y0))
            .unwrap_or_default();
        // The machine's own limits ($$) when known, else the verified board's.
        let machine = self.device.read(cx).params.read(cx).machine.clone();
        let (tx, ty) = machine.as_ref().and_then(|m| m.travel).unwrap_or((TRAVEL_MM, TRAVEL_MM));
        let over = w > tx || h > ty;
        let mut warn = String::new();
        if over {
            warn.push_str(&format!("⚠ 超出机器行程 {tx:.0} × {ty:.0} mm！"));
        }
        if let Some(max) = machine.as_ref().and_then(|m| m.max_feed()).filter(|m| profile.write_speed > *m) {
            warn.push_str(&format!("写字速度 {:.0} 高于机器最大速度 {max:.0}，将按最大速度运行。", profile.write_speed));
        }
        if !profile.firmware.supported() {
            window.push_notification(Notification::error("当前固件设置为 Marlin，暂不支持书写（设备 › 参数设置）"), cx);
            return;
        }
        let pages = written.len();
        let desc = format!(
            "第 {} / {pages} 页（{strokes} 笔），书写范围 {w:.1} × {h:.1} mm。{warn}请确认纸张已放好、笔已装好，起点为当前原点；写完后笔会回到原点。",
            first + 1,
        );
        let title = format!("是否立即书写第 {} 页？", first + 1);
        self.show_device_pane();
        let app = cx.entity();
        window.open_alert_dialog(cx, move |a, _w, _cx| {
            let app = app.clone();
            a.title(title.clone()).description(desc.clone()).confirm().ok_text("开始").on_ok(move |_, _w, cx| {
                app.update(cx, |t, cx| t.run_page(first, cx));
                true
            })
        });
    }

    /// Stream page `page` now (no prompt).
    pub(crate) fn run_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let written = self.written_pages(cx);
        let Some(chosen) = written.get(page) else { return };
        let profile = &cx.global::<AppState>().settings.device.profile;
        self.stream_page(page, gcode::emit_written(chosen, profile), &chosen.page.stroke_chars, cx);
    }

    /// Build the job and its progress map from the same strokes, including for a local rewrite.
    pub(super) fn page_job(&self, page: usize, code: gcode::PageCode, stroke_chars: &[usize], cx: &App) -> (Job, resume::JobMeta) {
        let ids = self.doc.read(cx).doc().ids();
        let meta = resume::JobMeta::new(page, &code.stroke_lines, stroke_chars, ids);
        let job = Job { first_page: page, pages: vec![code.text], maps: vec![code.stroke_lines], pens: vec![code.pens] };
        (job, meta)
    }

    /// A full page and a resumed suffix use the same job and sheet-change bookkeeping.
    pub(super) fn stream_page(&mut self, page: usize, code: gcode::PageCode, stroke_chars: &[usize], cx: &mut Context<Self>) {
        let (job, meta) = self.page_job(page, code, stroke_chars, cx);
        self.resume.job_started(Some(meta));
        (self.writing, self.sheet_change) = (Some(page), None);
        self.device.update(cx, |d, cx| d.run(job, cx));
    }

    /// A 书写 job ended: done → select the next page and ask for a new sheet (a toast and the
    /// task pane card; nothing blocks jogging or 设为原点 meanwhile). Returns the toast text.
    fn writing_ended(&mut self, ev: &DevEvent, cx: &mut Context<Self>) -> Option<String> {
        let DevEvent::JobEnded { outcome, .. } = ev else { return None };
        let page = self.writing.take()?;
        if *outcome != JobOutcome::Done {
            return None;
        }
        let pages = self.doc.read(cx).layout_doc().pages.len();
        if page + 1 >= pages {
            return Some(format!("第 {} 页已写完（全部 {pages} 页），笔已回到原点", page + 1));
        }
        self.sheet_change = Some((page, page + 1));
        self.goto_page(page + 1, cx);
        Some(format!("第 {} 页已写完，笔已回到原点。请换纸，然后点「书写」写第 {} 页（已选中）", page + 1, page + 2))
    }

    fn on_device_event(&mut self, ev: DevEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Calibration and local rewrites must preserve the document break point.
        let job = self.device.read(cx).job;
        let calibrating = job.is_some_and(|j| j.calibration || j.depth_probe || j.depth_verify);
        let local_rewrite = job.is_some_and(|j| j.local_rewrite);
        let at = if calibrating || local_rewrite {
            None
        } else {
            let doc = self.doc.read(cx).doc();
            self.resume.observe(&ev, doc.chars(), doc.ids())
        };
        let interrupted = matches!(&ev, DevEvent::JobEnded { outcome: JobOutcome::Stopped | JobOutcome::Failed(_), .. });
        let page_done = self.writing_ended(&ev, cx);
        match &ev {
            DevEvent::JobEnded { .. } => {
                self.doc.update(cx, |d, cx| d.set_writing_highlight(None, cx));
                if local_rewrite {
                    self.resume.clear_meta();
                }
            }
            DevEvent::Progress { page, done, .. } if !calibrating => {
                let id = self.resume.writing_char_id(*page, *done);
                let idx = id.and_then(|id| self.doc.read(cx).doc().ids().iter().position(|&x| x == id));
                self.doc.update(cx, |d, cx| d.set_writing_highlight(idx, cx));
            }
            DevEvent::AwaitingSheet { .. } if !calibrating => {
                self.doc.update(cx, |d, cx| d.set_writing_highlight(None, cx));
            }
            _ => {}
        }
        let notice = self.device.update(cx, |d, cx| d.on_event(ev, cx));
        match notice {
            Notice::None => {}
            Notice::Info(m) => window.push_notification(Notification::info(page_done.unwrap_or(m)), cx),
            Notice::Warn(m) => {
                let m = match at {
                    Some(c) if interrupted => format!("{m}。如需续写，可用「断点续写」（已记住「{c}」）"),
                    Some(c) => format!("{m}（将从「{c}」所在笔画继续）"),
                    None => m,
                };
                window.push_notification(Notification::warning(m), cx)
            }
            Notice::Error(m) => {
                let m = match at {
                    Some(c) if interrupted => format!("{m}。如需续写，可用「断点续写」（已记住「{c}」）"),
                    _ => m,
                };
                window.push_notification(Notification::error(m), cx)
            }
            Notice::Alarm(m) => {
                let device = self.device.clone();
                let n = Notification::warning(m).action(move |_, _, _| {
                    let device = device.clone();
                    Button::new("alarm-unlock").small().primary().label("解锁").on_click(move |_, _w, cx| {
                        device.read(cx).send(DevCommand::Unlock);
                    })
                });
                window.push_notification(n, cx);
            }
            Notice::AwaitingPen(colour) => {
                let device = self.device.clone();
                let name = penkaku_core::profile::colour_name(colour);
                window.open_alert_dialog(cx, move |a, _w, _cx| {
                    let (ok, cancel) = (device.clone(), device.clone());
                    a.title("换笔提示")
                        .description(format!("您已启用多色绘制，请更换笔颜色为：{name}"))
                        .confirm()
                        .ok_text("换笔完成")
                        .cancel_text("停止任务")
                        .on_ok(move |_, _w, cx| {
                            ok.update(cx, |d, cx| d.next_sheet(cx));
                            true
                        })
                        .on_cancel(move |_, _w, cx| {
                            cancel.update(cx, |d, cx| d.stop(cx));
                            true
                        })
                });
            }
        }
        cx.notify();
    }
}
