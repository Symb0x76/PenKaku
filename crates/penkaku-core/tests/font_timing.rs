//! Run with cargo test -p penkaku-core --release --test font_timing -- --ignored --nocapture

use std::time::Instant;

use penkaku_core::font::library::FontLibrary;
use penkaku_core::font::svg::{self, FontMeta, FontSource};
use penkaku_core::font::{Font, Glyph};

fn median_ms(mut run: impl FnMut()) -> f64 {
    run();
    let mut samples = [0.0; 9];
    for ms in &mut samples {
        let start = Instant::now();
        run();
        *ms = start.elapsed().as_secs_f64() * 1000.0;
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

#[test]
#[ignore]
fn font_timing() {
    let dir = std::env::temp_dir().join(format!("penkaku-font-timing-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let lib = FontLibrary::new(dir.clone(), vec![]);
    let stroke = (0..16).map(|n| (n as f32 / 4.0, n as f32 / 8.0)).collect();
    let glyph = Glyph { advance: 7.0, strokes: vec![stroke; 4] };
    let font = Font { glyphs: ('一'..).take(512).map(|c| (c, glyph.clone())).collect() };
    for i in 0..32 {
        let meta = FontMeta { name: format!("字体{i}"), source: FontSource::Imported };
        std::fs::write(dir.join(format!("{i}.svg")), svg::write(&font, &meta)).unwrap();
    }
    let entries = lib.scan();
    assert_eq!(entries.len(), 32);
    let scan = median_ms(|| assert_eq!(lib.scan().len(), entries.len()));
    let load = median_ms(|| {
        for entry in &entries {
            assert_eq!(entry.load().unwrap().0.glyphs.len(), 512);
        }
    });
    println!("FONT_TIMING 32 × 512 glyphs, median scan={scan:.2} ms load={load:.2} ms");
    std::fs::remove_dir_all(dir).unwrap();
}
