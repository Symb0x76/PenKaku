//! Table forms, inline objects and pictures in DOCX and output files.

use gpui_kit::*;
use penkaku_doc::EditDoc;

use super::{Autotest, wait};
use crate::state::AppState;
use crate::{doc_view, file_ops};

impl Autotest {
    pub(super) async fn table_form(&self, cx: &mut AsyncApp) {
        // Table forms: a 2×2 form; Tab adds a cell; a clipped cell overflows and 批量溢出
        // (shrink) fixes it; a 30-name list makes 30 pages; DOCX keeps the text through Word
        // tables. Template, settings and text are put back.
        use penkaku_core::layout::{CELL_BREAK, Overflow};
        use penkaku_template::table::ColWidth;
        let b = CELL_BREAK;
        let (saved_doc, saved_settings) = cx.update(|cx| (self.app.read(cx).doc.read(cx).doc().clone(), cx.global::<AppState>().settings.clone()));
        let view = cx.update(|cx| self.app.read(cx).doc.clone());
        cx.update(|cx| {
            let mut t = penkaku_template::Template::table("自测表格", (210.0, 297.0));
            if let penkaku_template::TemplateKind::Table(tt) = &mut t.kind {
                tt.insert_table(0, 2, 2, ColWidth::Fixed(40.0), 210.0, 20.0).unwrap();
                tt.pages[0].tables[0].cells[3].overflow = Overflow::Clip;
            }
            cx.global_mut::<AppState>().templates.upsert(t);
            self.app.update(cx, |a, cx| a.apply_template(Some("自测表格".into()), cx));
            view.update(cx, |v, cx| v.replace_doc(EditDoc::from_text("你"), cx));
        });
        wait(cx, 300).await;
        self.dispatch(cx, vec![Box::new(doc_view::DocEnd), Box::new(doc_view::ToggleIndent)]);
        wait(cx, 300).await;
        let tab = cx.update(|cx| {
            let d = view.read(cx).doc();
            d.text() == format!("你{b}") && d.caret() == 2
        });
        cx.update(|cx| view.update(cx, |v, cx| v.replace_doc(EditDoc::from_text(&format!("你{b}好{b}你好{b}{}", "你好".repeat(20))), cx)));
        wait(cx, 300).await;
        let (cells, over) = cx.update(|cx| {
            let l = view.read(cx).layout_doc();
            (l.cells.len(), l.overflowing().count())
        });
        cx.update(|cx| crate::table_ui::batch_overflow(&view, 0, cx));
        wait(cx, 300).await;
        let fixed = cx.update(|cx| over == 1 && view.read(cx).layout_doc().overflowing().count() == 0);
        let pages = cx.update(|cx| {
            let Some(penkaku_template::TemplateKind::Table(tt)) = cx.global::<AppState>().active_template().map(|t| t.kind) else { return 0 };
            let names: Vec<String> = (1..=30).map(|i| format!("你{i}")).collect();
            let chars = view.read(cx).doc_chars().to_vec();
            let edits = tt.batch_pages(&chars, &names, 0, 1).unwrap_or_default();
            view.update(cx, |v, cx| v.replace_many(edits, cx));
            view.read(cx).layout_doc().pages.len()
        });
        let docx = cx.update(|cx| {
            let st = cx.global::<AppState>();
            let d = view.read(cx).doc().clone();
            let p = std::env::temp_dir().join("chixie-autotest-table.docx");
            file_ops::save(&p, &d, 7, &file_ops::table_shapes(st.active_template().as_ref())).and_then(|()| file_ops::open(&p)).is_ok_and(|l| l.doc.text() == d.text())
        });
        cx.update(|cx| {
            let st = cx.global_mut::<AppState>();
            st.templates.remove("自测表格");
            st.save_templates();
            st.settings = saved_settings;
            view.update(cx, |v, cx| v.replace_doc(saved_doc, cx));
        });
        println!("AUTOTEST_TABLE tab={tab} cells={cells} overflow_fixed={fixed} batch_pages={pages} docx={docx}");
    }

    pub(super) async fn inline_table_and_diagram(&self, cx: &mut AsyncApp) {
        // Inline table on a free page: insert 2×3, type, Tab past the last cell (a new row), the
        // pen-drawn frame, a DOCX round trip, and undo back to the text before. Then a flowchart:
        // drawn, in the G-code, through DOCX. Document and settings are put back.
        let (saved_doc, saved_settings) = cx.update(|cx| (self.app.read(cx).doc.read(cx).doc().clone(), cx.global::<AppState>().settings.clone()));
        let view = cx.update(|cx| self.app.read(cx).doc.clone());
        cx.update(|cx| {
            self.app.update(cx, |a, cx| a.apply_template(None, cx));
            view.update(cx, |v, cx| {
                v.replace_doc(EditDoc::from_text("前文"), cx);
                v.edit_doc(|d| {
                    d.move_to(d.len(), false);
                    d.insert_table(2, 3, 90.0);
                    true
                }, cx);
                v.type_text("表", cx);
            });
        });
        wait(cx, 300).await;
        self.dispatch(cx, (0..6).map(|_| Box::new(doc_view::ToggleIndent) as Box<dyn Action>).collect());
        wait(cx, 300).await;
        let (cells, frame) = cx.update(|cx| {
            let v = view.read(cx);
            let t = v.inline_table();
            let anchor = t.as_ref().map_or(usize::MAX, |t| t.anchor);
            let frame = v.layout_doc().pages.iter().flat_map(|p| p.stroke_chars.iter()).filter(|&&c| c == anchor).count();
            (t.map_or(0, |t| t.cells.len()), frame)
        });
        // 框线 off: the frame goes, the text stays; undone so the undo count below holds.
        let unframed = cx.update(|cx| {
            view.update(cx, |v, cx| v.edit_doc(|d| d.toggle_table_borders(), cx));
            let v = view.read(cx);
            let anchor = v.inline_table().map_or(usize::MAX, |t| t.anchor);
            let n = v.layout_doc().pages.iter().flat_map(|p| p.stroke_chars.iter()).filter(|&&c| c == anchor).count();
            view.update(cx, |v, cx| v.edit_doc(|d| {
                d.undo();
                true
            }, cx));
            n
        });
        let p = std::env::temp_dir().join("chixie-autotest-inline-table.docx");
        let docx = cx.update(|cx| {
            let d = view.read(cx).doc().clone();
            file_ops::save(&p, &d, 7, &[]).and_then(|()| file_ops::open(&p)).is_ok_and(|l| l.doc.document().same_content(d.document()))
        });
        self.dispatch(cx, (0..3).map(|_| Box::new(doc_view::Undo) as Box<dyn Action>).collect());
        wait(cx, 300).await;
        let restored = cx.update(|cx| view.read(cx).doc().text() == "前文");
        println!("AUTOTEST_INLINE_TABLE cells={cells} frame={frame} unframed={unframed} docx={docx} restored={restored}");

        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.replace_doc(EditDoc::from_text(""), cx);
                v.edit_doc(|d| {
                    d.insert_diagram(crate::insert_ui::SAMPLE_FLOWCHART);
                    true
                }, cx);
            })
        });
        wait(cx, 300).await;
        let (drawn, errors, in_gcode) = cx.update(|cx| {
            let st = cx.global::<AppState>();
            let l = view.read(cx).layout_doc();
            let drawn = l.pages.iter().flat_map(|p| p.stroke_chars.iter()).filter(|&&c| c == 0).count();
            let gcode: String = l.pages.iter().map(|p| penkaku_output::emit(p, &st.settings.device.profile)).collect();
            (drawn, l.block_errors.len(), gcode.matches("G1").count() >= drawn)
        });
        let docx = cx.update(|cx| {
            let d = view.read(cx).doc().clone();
            file_ops::save(&p, &d, 7, &[]).and_then(|()| file_ops::open(&p)).is_ok_and(|l| l.doc.document().same_content(d.document()))
        });
        let _ = std::fs::remove_file(&p);
        cx.update(|cx| {
            cx.global_mut::<AppState>().settings = saved_settings;
            view.update(cx, |v, cx| v.replace_doc(saved_doc, cx));
        });
        // The sample has 4 nodes and 4 links: 4 outlines + 4 links + 4 arrowheads, plus label
        // glyphs when the font has them (the demo font has almost none).
        println!("AUTOTEST_DIAGRAM drawn={} errors={errors} in_gcode={in_gcode} docx={docx}", drawn >= 12);
    }

    pub(super) async fn pictures(&self, cx: &mut AsyncApp) {
        // 图片: a document with two pictures (a 60 × 40 mm PNG and a 30 × 30 mm one) saved as DOCX,
        // 导入 back: two 图k spaces at those sizes, and a one-sheet picture PDF with both images.
        use penkaku_core::layout::{Block, ImageData, OBJECT};
        let p = std::env::temp_dir().join("penkaku-autotest-pictures.docx");
        let view = cx.update(|cx| self.app.read(cx).doc.clone());
        let saved_doc = cx.update(|cx| view.read(cx).doc().clone());
        let mut d = EditDoc::from_text(&format!("图如下\n{OBJECT}\n{OBJECT}\n完"));
        for (k, (w, h)) in [(4usize, (60.0, 40.0)), (6, (30.0, 30.0))] {
            // DOCX import preserves the pixel aspect ratio at the supplied width.
            let mut png = Vec::new();
            image::RgbaImage::from_pixel(w as u32, h as u32, image::Rgba([200, 30, 30, 255]))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).expect("fixture PNG");
            d.set_block(k, Block::Picture { w_mm: w, h_mm: h, number: (k as u32 - 2) / 2, media: format!("{k}.png"), data: ImageData::new(png) });
        }
        let saved = file_ops::save(&p, &d, 7, &[]).is_ok();
        let chars = match crate::import_ui::read_import(&p, false) {
            Ok(crate::import_ui::ImportSource::Chars(c)) => c,
            _ => Vec::new(),
        };
        cx.update(|cx| view.update(cx, |v, cx| v.import_chars(chars, penkaku_doc::import::ImportMode::Overwrite, cx)));
        wait(cx, 300).await;
        let (spaces, sheets, images) = cx.update(|cx| {
            let v = view.read(cx);
            let doc = v.doc().document();
            let slots: Vec<(u32, f32, f32)> = v.layout_doc().pictures.iter().map(|s| (s.number, s.w.round(), s.h.round())).collect();
            let items: Vec<penkaku_output::picture_sheet::SheetItem> = v.layout_doc().pictures.iter().map(|s| penkaku_output::picture_sheet::SheetItem { number: s.number, w: s.w, h: s.h, data: penkaku_doc::picture_data(doc, s.char_ix) }).collect();
            let font = cx.global::<AppState>().font_set.clone();
            let pdf = penkaku_output::picture_sheet::picture_pdf(&items, &*font, &Default::default());
            let images = String::from_utf8_lossy(&pdf).matches("/Subtype /Image").count() + String::from_utf8_lossy(&pdf).matches("/Subtype/Image").count();
            let sheets = penkaku_output::picture_sheet::pack(&items, &Default::default()).iter().map(|q| q.sheet + 1).max().unwrap_or(0);
            (slots, sheets, images)
        });
        let _ = std::fs::remove_file(&p);
        cx.update(|cx| view.update(cx, |v, cx| v.replace_doc(saved_doc, cx)));
        println!("AUTOTEST_PICTURES saved={saved} spaces={:?} sheets={sheets} images={images}", spaces);
    }
}
