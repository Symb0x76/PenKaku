//! 设备: connection, job controls, calibration, firmware and exports.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penkaku_device::job::PatrolMode;

use crate::app::{PageTool, PenKakuApp, Stage};
use crate::ribbon::{big, group, small, stack};

impl PenKakuApp {
    #[inline(never)]
    pub(super) fn tab_device(&self, cx: &mut Context<Self>) -> AnyElement {
        let dev = self.device.read(cx);
        let (connected, summary) = (dev.is_connected(), dev.summary());
        let alarm = dev.status.as_ref().is_some_and(|s| crate::device::state_zh(&s.state) == "报警");
        let job = dev.job;
        let running = job.is_some();
        let paused = job.is_some_and(|j| j.paused);
        let pick = self.page_pick("write-page-pick", cx);
        let muted = cx.theme().muted_foreground;
        let write_btn = big("start", "书写", IconName::PencilLine)
            .disabled(!connected || running)
            .tooltip("书写选中的页；写完后换纸，再选下一页书写")
            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.start_job(w, cx)));
        h_flex()
            .h_full()
            .child(group(
                cx,
                "conn",
                "连接与状态",
                h_flex()
                    .gap_1()
                    .child(if connected {
                        big("disconnect", "断开", IconName::Unplug)
                            .disabled(running)
                            .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.device.update(cx, |d, cx| d.disconnect(cx))))
                    } else {
                        big("connect", "连接设备", IconName::Plug).primary().on_click(cx.listener(|t, _: &ClickEvent, _w, cx| {
                            t.show_device_pane();
                            t.device.update(cx, |d, cx| d.connect(cx));
                        }))
                    })
                    .child(
                        v_flex()
                            .w(px(150.))
                            .gap_1()
                            .child(div().text_xs().text_color(muted).child(summary))
                            // Alarm: unlock right here instead of hunting for it in the pane.
                            .when(alarm, |el| {
                                el.child(
                                    Button::new("ribbon-unlock")
                                        .xsmall()
                                        .danger()
                                        .label("解锁 $X")
                                        .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.device.update(cx, |d, _cx| d.send(penkaku_device::device::Command::Unlock)))),
                                )
                            }),
                    ),
                None,
            ))
            .child(group(
                cx,
                "write",
                "书写作业",
                h_flex()
                    .gap_0p5()
                    // Idle: 书写 is the one primary action. Running: 暂停/继续 + 停止 take its place.
                    .when(!running, |el| el.child(if connected { write_btn.primary() } else { write_btn }))
                    .when(running, |el| {
                        el.child(
                            big(if paused { "resume" } else { "pause" }, if paused { "继续" } else { "暂停" }, if paused { IconName::Play } else { IconName::Pause })
                                .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.device.update(cx, |d, cx| d.toggle_pause(cx)))),
                        )
                        .child(big("stop", "停止", IconName::Square).on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.device.update(cx, |d, cx| d.stop(cx)))))
                    })
                    .child(stack([
                        pick,
                        small("write-resume", "断点续写", IconName::Redo)
                            .disabled(running)
                            .tooltip("从选中的字符继续书写被中断的页面")
                            .on_click(cx.listener(|t, _: &ClickEvent, _w, cx| t.open_resume(cx)))
                            .into_any_element(),
                        small("write-redo", "局部重写", IconName::Redo)
                            .disabled(!connected || running)
                            .tooltip("只重写选中的文字（用于墨迹淡或断墨）")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_local_rewrite(w, cx)))
                            .into_any_element(),
                        small("write-sd", "上传 SD 卡", IconName::Upload)
                            .disabled(running)
                            .tooltip("上传此页到无线控制板的SD卡并开始书写（炽写 ESP32 固件）")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_sd_upload(w, cx)))
                            .into_any_element(),
                    ])),
                None,
            ))
            .child(group(
                cx,
                "page-tools",
                "对位与校准",
                h_flex()
                    .gap_0p5()
                    .child(
                        big("patrol", "巡边", IconName::Square)
                            .disabled(!connected || running)
                            .tooltip("抬笔沿书写区域走一圈，检查纸张位置")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.start_tool(PageTool::Patrol(PatrolMode::Up, false), w, cx))),
                    )
                    .child(stack([
                        {
                            let this = cx.entity().downgrade();
                            small("patrol-more", "巡边方式", IconName::ChevronDown)
                                .disabled(!connected || running)
                                .dropdown_menu(move |m, _w, _cx| {
                                    let combos = [false, true].into_iter().flat_map(|t| PatrolMode::ALL.into_iter().map(move |m| (m, t)));
                                    combos.fold(m, |m, (mode, template)| {
                                        let this = this.clone();
                                        let range = if template { "模板框线区域" } else { "实际书写区域" };
                                        m.item(PopupMenuItem::new(format!("{} · {range}", mode.label())).on_click(move |_, w, cx| {
                                            let _ = this.update(cx, |t, cx| t.start_tool(PageTool::Patrol(mode, template), w, cx));
                                        }))
                                    })
                                })
                                .into_any_element()
                        },
                        small("pen-calib-ribbon", "落笔校准…", IconName::PencilLine)
                            .disabled(!connected || running)
                            .tooltip("画一排深浅不同的线，点选最合适的一条来设定落笔高度；换笔后只需重做此校准")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| {
                                t.show_device_pane();
                                t.device.update(cx, |d, cx| d.open_pen_calibration(w, cx));
                            }))
                            .into_any_element(),
                        small("depth-calib-ribbon", "深度校准…", IconName::Grid3x3)
                            .disabled(!connected || running)
                            .tooltip("3×3 网格测量机器底板倾斜；换笔后只需重做单点落笔校准")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| {
                                t.show_device_pane();
                                t.device.update(cx, |d, cx| d.open_depth_calibration(w, cx));
                            }))
                            .into_any_element(),
                        small("ruling", "绘制框架线", IconName::Grid3x3)
                            .disabled(!connected || running)
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.start_tool(PageTool::Ruling, w, cx)))
                            .into_any_element(),
                    ])),
                None,
            ))
            .child(group(
                cx,
                "output",
                "输出与固件",
                h_flex()
                    .gap_0p5()
                    .child(big("export-gcode", "导出 G-code", IconName::FileDown).on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.export(w, cx))))
                    .child(stack([
                        small("export-pdf", "导出 PDF…", IconName::FileDown)
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_backstage(Stage::Export, w, cx)))
                            .into_any_element(),
                        small("print", "打印…", IconName::Printer)
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| t.open_backstage(Stage::Export, w, cx)))
                            .into_any_element(),
                        small("firmware", "固件参数 ($)…", IconName::Settings2)
                            .disabled(!connected || running)
                            .tooltip("查看和修改控制板的 Grbl $ 参数")
                            .on_click(cx.listener(|t, _: &ClickEvent, w, cx| crate::firmware::open(t.device.clone(), w, cx)))
                            .into_any_element(),
                    ])),
                None,
            ))
            .child(group(
                cx,
                "pane",
                "工作区",
                h_flex().child(big("pane", if self.show_pane { "隐藏面板" } else { "设备面板" }, IconName::PanelRight)
                    .on_click(cx.listener(Self::toggle_device_pane))),
                None,
            ))
            .into_any_element()
    }
}
