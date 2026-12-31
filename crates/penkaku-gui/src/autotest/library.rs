//! Imported forms, template packages and the watched local font library.

use gpui_kit::*;
use penkaku_core::font::library::FontKey;

use super::{Autotest, wait};
use crate::app;
use crate::state::AppState;

impl Autotest {
    pub(super) fn detect_forms(&self, cx: &mut AsyncApp) {
        // 导入 PDF/图片: a generated PDF form (exact, in mm) and a tilted photo of another form
        // become pages of a new table template; the photo also leaves a background image.
        use penkaku_import::synth::{self, Form, Shot, Style};
        let pdf = penkaku_import::detect(&synth::pdf(&[(Form::merged_header(), Style::Lines, false)])).unwrap_or_default();
        let photo = {
            let img = synth::render(&Form::mixed(), &Shot::photo(4.0, 0.06, 2));
            let mut png = std::io::Cursor::new(Vec::new());
            let _ = img.write_to(&mut png, image::ImageFormat::Png);
            penkaku_import::detect(png.get_ref()).unwrap_or_default()
        };
        let templates = cx.update(|cx| self.app.read(cx).templates.clone());
        let mut result = (Vec::new(), Vec::new());
        let _ = cx.update_window(self.window, |_, window, cx| {
            let ix = {
                let st = cx.global_mut::<AppState>();
                st.templates.upsert(penkaku_template::Template::table("自测导入", (210.0, 297.0)))
            };
            templates.update(cx, |v, cx| {
                v.select(ix, window, cx);
                v.apply_import(&pdf, 160.0, 25.0, 40.0, window, cx);
                v.add_page_for_test(cx);
                v.apply_import(&photo, 170.0, 20.0, 30.0, window, cx);
                result = v.draft_tables();
            });
        });
        let (cells, files) = result;
        let dir = cx.update(|cx| cx.global::<AppState>().templates_path.parent().map(|p| p.join("template_assets")));
        let background = files.len() == 1 && dir.as_ref().is_some_and(|d| d.join(&files[0]).exists());
        for f in &files {
            if let Some(d) = &dir {
                let _ = std::fs::remove_file(d.join(f));
            }
        }
        cx.update(|cx| {
            cx.global_mut::<AppState>().templates.remove("自测导入");
        });
        let _ = cx.update_window(self.window, |_, window, cx| templates.update(cx, |v, cx| v.select(0, window, cx)));
        println!("AUTOTEST_DETECT pdf_cells={:?} photo_cells={:?} background={background}", cells.first(), cells.get(1));
    }

    pub(super) fn template_library(cx: &mut AsyncApp) {
        // Template library: a table template with a background goes out as a ZIP, is deleted, comes
        // back in (same cells, same background bytes), and the gallery filters it by tag.
        use penkaku_template::table::{Background, ColWidth};
        use penkaku_template::{Template, TemplateKind};
        let (roundtrip, background, gallery) = cx.update(|cx| {
            let assets = cx.global::<AppState>().template_lib.assets.clone();
            let _ = std::fs::create_dir_all(&assets);
            let png = {
                let img = image::GrayImage::from_fn(40, 30, |x, y| image::Luma([((x * 5 + y * 9) % 255) as u8]));
                let mut b = std::io::Cursor::new(Vec::new());
                let _ = img.write_to(&mut b, image::ImageFormat::Png);
                b.into_inner()
            };
            let _ = std::fs::write(assets.join("autotest-bg.png"), &png);
            let mut t = Template::table("自测库", (210.0, 297.0));
            t.tags = vec!["教育学习".into()];
            if let TemplateKind::Table(tt) = &mut t.kind {
                let _ = tt.insert_table(0, 2, 3, ColWidth::Fixed(30.0), 210.0, 20.0);
                tt.pages[0].background = Some(Background { file: "autotest-bg.png".into(), x: 0.0, y: 0.0, w: 100.0, h: 75.0, opacity: 0.5 });
            }
            let zip = std::env::temp_dir().join("chixie-autotest-templates.zip");
            let st = cx.global_mut::<AppState>();
            st.templates.upsert(t.clone());
            st.save_templates();
            let saved = st.template_lib.path_of("自测库").exists();
            let exported = st.template_lib.export(std::slice::from_ref(&t), &zip).is_ok();
            st.templates.remove("自测库");
            st.save_templates();
            let gone = !st.template_lib.path_of("自测库").exists();
            let _ = std::fs::remove_file(assets.join("autotest-bg.png"));
            let imported = st.template_lib.import(&[zip]).unwrap_or_default();
            st.reload_templates();
            let back = st.templates.get("自测库").cloned();
            let cells = |t: &Template| match &t.kind {
                TemplateKind::Table(tt) => tt.pages[0].tables[0].cells.len(),
                _ => 0,
            };
            let roundtrip = saved && exported && gone && imported == vec!["自测库".to_string()] && back.as_ref().is_some_and(|b| cells(b) == 6);
            let background = back.as_ref().and_then(|b| match &b.kind {
                TemplateKind::Table(tt) => tt.pages[0].background.clone(),
                _ => None,
            }).is_some_and(|bg| std::fs::read(assets.join(bg.file)).ok() == Some(png.clone()));
            let names = |tag: &str, cx: &App| crate::app::templates_ctl::gallery_list(1, Some(tag), 0, "", cx).into_iter().map(|t| t.name).collect::<Vec<_>>();
            let gallery = names("教育学习", cx).contains(&"自测库".to_string())
                && !names("人物角色", cx).contains(&"自测库".to_string())
                && crate::app::templates_ctl::all_tags(cx).contains(&"教育学习".to_string());
            let st = cx.global_mut::<AppState>();
            st.templates.remove("自测库");
            st.save_templates();
            (roundtrip, background, gallery)
        });
        println!("AUTOTEST_LIBRARY roundtrip={roundtrip} background={background} gallery={gallery}");
    }

    pub(super) async fn font_library(&self, cx: &mut AsyncApp) {
        // Fonts: a file dropped into the library folder is picked up by the watcher, can take the
        // 英文字体 role, and survives export + import.
        use penkaku_core::font::svg::{self, FontMeta, FontSource};
        use penkaku_core::font::{Font, Glyph};
        let glyph = Glyph { advance: 3.0, strokes: vec![vec![(0.0, 7.0), (1.5, 0.0), (3.0, 7.0)]] };
        let dropped = Font { glyphs: [('A', glyph.clone())].into_iter().collect() };
        let dir = cx.update(|cx| cx.global::<AppState>().fonts.dir());
        let _ = std::fs::write(dir.join("autotest-latin.svg"), svg::write(&dropped, &FontMeta { name: "测试英文".into(), source: FontSource::Imported }));
        wait(cx, 2500).await;
        let id = cx.update(|cx| cx.global::<AppState>().fonts.id_of("测试英文"));
        if let Some(id) = id {
            let _ = cx.update_window(self.window, |_, window, cx| self.app.update(cx, |a, cx| a.set_role(id, app::fonts_ctl::Role::English, window, cx)));
        }
        wait(cx, 1500).await;
        let routed = cx.update(|cx| {
            use penkaku_core::font::fontset::Glyphs as _;
            cx.global::<AppState>().font_set.glyph('A', 0) == Some(&glyph)
        });
        let round_trip = id.is_some_and(|id| {
            let zip = std::env::temp_dir().join("chixie-autotest-fonts.zip");
            cx.update(|cx| {
                let lib = &cx.global::<AppState>().fonts.library;
                let key = FontKey::from_local_id(id);
                lib.export(std::slice::from_ref(&key), &zip).and_then(|()| lib.import(&[zip])).is_ok_and(|keys| keys == [key])
            })
        });
        println!("AUTOTEST_FONTS watched={} english_routed={routed} export_import={round_trip}", id.is_some());
        // Leave the demo settings and library as they were for the next run.
        let _ = cx.update_window(self.window, |_, window, cx| self.app.update(cx, |a, cx| a.clear_role(app::fonts_ctl::Role::English, window, cx)));
        let _ = std::fs::remove_file(dir.join("autotest-latin.svg"));
    }
}
