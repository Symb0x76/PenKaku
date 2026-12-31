//! Simulated Grbl jobs, sheet changes, recovery and firmware settings.

use gpui_kit::*;

use super::{Autotest, shot, wait};
use crate::state::AppState;
use crate::{app, doc_view, firmware};

impl Autotest {
    pub(super) async fn write_pages(&self, cx: &mut AsyncApp) {
        // Device: connect to the simulator, write both pages with a sheet change in between.
        let device = cx.update(|cx| self.app.read(cx).device.clone());
        cx.update(|cx| {
            self.app.update(cx, |a, cx| {
                (a.tab, a.show_pane) = (app::TAB_DEVICE, true);
                cx.notify();
            });
            device.update(cx, |d, cx| d.connect(cx));
        });
        wait(cx, 500).await;
        let connected = cx.update(|cx| device.read(cx).connected.clone());
        // 选页书写: one page per job. After page 1 the 换纸 card shows and page 2 is selected;
        // meanwhile jog + 设为原点 work (nothing modal, no job). Then 书写 the selected page.
        let mut recoveries = 0;
        let (mut sheet_card, mut jog_ok, mut pages_done) = (None, false, 0);
        let pages = cx.update(|cx| self.app.read(cx).doc.read(cx).layout_doc().pages.len());
        cx.update(|cx| self.app.update(cx, |a, cx| a.goto_page(0, cx)));
        for k in 0..pages {
            cx.update(|cx| self.app.update(cx, |a, cx| a.run_page(a.write_page(cx), cx)));
            for _ in 0..300 {
                wait(cx, 100).await;
                match cx.update(|cx| device.read(cx).job) {
                    None => break,
                    // After a simulated USB drop (PENKAKU_SIM_DROP_AT): re-zero and continue.
                    Some(j) if j.recovered.is_some() => {
                        recoveries += 1;
                        cx.update(|cx| {
                            device.update(cx, |d, cx| {
                                d.send(penkaku_device::device::Command::Zero);
                                d.resume_job(cx);
                            })
                        });
                    }
                    Some(_) => {}
                }
            }
            wait(cx, 300).await;
            if cx.update(|cx| device.read(cx).last_end.clone()) == Some(penkaku_device::device::JobOutcome::Done) {
                pages_done += 1;
            }
            if k == 0 {
                let (card, page) = cx.update(|cx| (self.app.read(cx).sheet_change, self.app.read(cx).write_page(cx)));
                sheet_card = card.map(|c| (c, page));
                // Fine-tune the new sheet with the card up: jog 1 mm (the pen parked at the
                // origin), then zero. The sim reports MPos and G92 resets it.
                let x = || cx.update(|cx| device.read(cx).status.as_ref().and_then(|s| s.mpos).map(|m| m[0]));
                use penkaku_device::device::Command as C;
                cx.update(|cx| device.read(cx).send(C::Jog { dx: 1.0, dy: 0.0, feed: 1500.0 }));
                wait(cx, 600).await;
                let jogged = x().is_some_and(|x| (x - 1.0).abs() < 0.01);
                cx.update(|cx| device.read(cx).send(C::Zero));
                wait(cx, 600).await;
                jog_ok = jogged && x().is_some_and(|x| x.abs() < 0.01) && cx.update(|cx| self.app.read(cx).sheet_change.is_some());
                // Then wander off: the next job must travel back to that origin before writing.
                cx.update(|cx| device.read(cx).send(C::Jog { dx: 3.0, dy: -2.0, feed: 1500.0 }));
                wait(cx, 600).await;
            }
            if k == 1 {
                // The Tx lines right after the last jog: pen up, rapid to the origin (the page
                // lines themselves are streamed, not logged).
                let after_jog: Vec<String> = cx.update(|cx| {
                    let log = &device.read(cx).log;
                    let tx: Vec<&String> = log.iter().filter(|(d, _)| *d == penkaku_device::device::Dir::Tx).map(|(_, l)| l).collect();
                    let jog = tx.iter().rposition(|l| l.starts_with("$J=")).map_or(tx.len(), |j| j + 1);
                    tx[jog..].iter().take(2).map(|l| l.to_string()).collect()
                });
                println!("AUTOTEST_ORIGIN after_jog={after_jog:?}");
            }
        }
        let card_after = cx.update(|cx| self.app.read(cx).sheet_change);
        cx.update(|cx| {
            let d = device.read(cx);
            println!(
                "AUTOTEST_DEVICE connected={connected:?} pages_done={pages_done}/{pages} sheet_card={sheet_card:?} jog_zero_while_waiting={jog_ok} card_after_last={card_after:?} recoveries={recoveries} outcome={:?} job_running={} status={:?}",
                d.last_end,
                d.job.is_some(),
                d.summary()
            );
        });
    }

    pub(super) async fn patrol_and_resume(&self, cx: &mut AsyncApp) {
        let device = cx.update(|cx| self.app.read(cx).device.clone());
        // 巡边 (pen up, written area of the caret's page): runs without a dialog.
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| a.start_tool(app::PageTool::Patrol(penkaku_device::job::PatrolMode::Up, false), window, cx));
        });
        for _ in 0..100 {
            wait(cx, 100).await;
            if cx.update(|cx| device.read(cx).job.is_none()) {
                break;
            }
        }
        cx.update(|cx| println!("AUTOTEST_PATROL outcome={:?}", device.read(cx).last_end));
        // 断点续写: select the 4th character, continue from it.
        let mut keys: Vec<Box<dyn Action>> = vec![Box::new(doc_view::DocStart)];
        keys.extend((0..3).map(|_| Box::new(doc_view::MoveRight) as Box<dyn Action>));
        keys.push(Box::new(doc_view::SelectRight));
        self.dispatch(cx, keys.iter().map(|k| k.boxed_clone()).collect());
        wait(cx, 300).await;
        let from = cx.update(|cx| {
            let d = self.app.read(cx).doc.read(cx).doc();
            d.chars().get(d.selection().start).copied()
        });
        let _ = cx.update_window(self.window, |_, window, cx| {
            self.app.update(cx, |a, cx| {
                a.open_resume(cx);
                a.start_resume(window, cx);
            })
        });
        for _ in 0..300 {
            wait(cx, 100).await;
            if cx.update(|cx| device.read(cx).job.is_none()) {
                break;
            }
        }
        wait(cx, 300).await;
        // The page ends there: the next page is selected for the sheet change.
        let next = cx.update(|cx| self.app.read(cx).sheet_change.map(|c| c.1));
        cx.update(|cx| println!("AUTOTEST_RESUME from={from:?} next_page={next:?} outcome={:?}", device.read(cx).last_end));
        // Put the selection back for the checks below.
        self.dispatch(cx, keys);
        wait(cx, 300).await;
        shot("DEVICE");
        wait(cx, 2500).await;
    }

    pub(super) async fn device_settings(&self, cx: &mut AsyncApp) {
        let device = cx.update(|cx| self.app.read(cx).device.clone());
        // 参数设置: machine specs from $$, and profile edits reaching the G-code.
        cx.update(|cx| {
            device.update(cx, |d, cx| {
                d.tab = 1;
                cx.notify();
            });
            let st = cx.global_mut::<AppState>();
            st.settings.device.profile.write_speed = 5000.0;
            st.settings.device.profile.pause_after_down_s = 0.1;
            st.settings.device.profile.pen_down_z = 2.5;
        });
        wait(cx, 300).await;
        cx.update(|cx| {
            let machine = device.read(cx).params.read(cx).machine.clone();
            let st = cx.global::<AppState>();
            let doc = self.app.read(cx).doc.read(cx).document();
            let g = penkaku_output::emit(&doc.pages[0], &st.settings.device.profile);
            println!(
                "AUTOTEST_PARAMS travel={:?} max_feed={:?} dwell={} feed5000={} pen_down_z2_5={}",
                machine.as_ref().and_then(|m| m.travel),
                machine.as_ref().and_then(|m| m.max_feed()),
                g.contains("\nG4 P0.1\n"),
                g.contains(" F5000\n"),
                g.contains("G1G90 Z2.5 F"),
            );
        });
        shot("PARAMS");
        // 固件参数: write one setting, read it back, then restore it.
        let value_of = |cx: &mut AsyncApp, key: &str| {
            cx.update(|cx| device.read(cx).params.read(cx).machine.as_ref().and_then(|m| m.all.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())))
        };
        let old = value_of(cx, "112");
        cx.update(|cx| device.read(cx).send(penkaku_device::device::Command::WriteSettings(vec![("112".into(), "4321".into())])));
        wait(cx, 600).await;
        let written = value_of(cx, "112").as_deref() == Some("4321");
        if let Some(v) = old.clone() {
            cx.update(|cx| device.read(cx).send(penkaku_device::device::Command::WriteSettings(vec![("112".into(), v)])));
            wait(cx, 600).await;
        }
        let restored = value_of(cx, "112") == old;
        let dialog_rows = cx
            .update_window(self.window, |_, window, cx| {
                let view = cx.new(|cx| firmware::FirmwareView::new(device.clone(), window, cx));
                view.read(cx).row_count()
            })
            .unwrap_or(0);
        println!("AUTOTEST_FIRMWARE written={written} restored={restored} rows={dialog_rows}");
        wait(cx, 2500).await;
        cx.update(|cx| {
            let st = cx.global_mut::<AppState>();
            st.settings.device.profile = Default::default();
            device.update(cx, |d, cx| {
                d.tab = 0;
                cx.notify();
            });
        });
    }
}
