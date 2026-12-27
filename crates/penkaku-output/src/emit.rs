//! `Document` → Grbl G-code for a pen plotter.
//!
//! Each stroke: travel (`G0`) to its start, pen down (+ optional dwell), write moves (`G1`), pen
//! up. The page starts with a pen-up. Feeds are always explicit: the ChiXie3 pen literals carry no
//! `F` and rely on the modal feed (see docs/protocol.md).
//!
//! 多色绘制: a page written with several pens is cut into colour runs. A manual changer gets a
//! pen stop (line + colour) at each run start; the device pauses there. An automatic changer gets
//! its put-back / pick-up macros written in front of the run's first stroke instead.

use std::fmt::Write;

use penkaku_core::layout::{Document, Page, Stroke};
use penkaku_core::depth::DepthCalibration;
use penkaku_core::font::fontset::Glyphs;
use penkaku_core::font::Glyph;
use penkaku_core::profile::{DeviceProfile, DeviceType, PenChange, PenSlot, Rgb, num};

use crate::plan::Written;

/// G-code body for one page. The pen starts and ends up.
pub fn emit(page: &Page, d: &DeviceProfile) -> String {
    emit_mapped(page, d).text
}

/// A page body plus its resume map.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageCode {
    pub text: String,
    /// Line index (0-based, into `text.lines()`) of each stroke's travel `G0`. Line 0 is the
    /// leading pen-up; stroke `k` runs from `stroke_lines[k]` up to the next entry.
    pub stroke_lines: Vec<usize>,
    /// 多色绘制 with a manual changer: (line, colour) where each colour run starts; the device
    /// asks for that pen there unless it is already in the holder. Empty when single-colour.
    pub pens: Vec<(usize, Rgb)>,
}

impl PageCode {
    /// The body restarted at stroke `k`: the leading pen-up, then everything from that stroke's
    /// travel on, byte-identical to the uninterrupted tail, with its own resume map (strokes
    /// renumbered from 0). `k >= strokes` gives just the pen-up.
    pub fn from_stroke(&self, k: usize) -> PageCode {
        let mut text = String::new();
        if let Some(first) = self.text.lines().next() {
            text.push_str(first);
            text.push('\n');
        }
        let mut stroke_lines = Vec::new();
        if let Some(&start) = self.stroke_lines.get(k) {
            for l in self.text.lines().skip(start) {
                text.push_str(l);
                text.push('\n');
            }
            stroke_lines = self.stroke_lines[k..].iter().map(|&s| s - start + 1).collect();
        }
        // The restarted body opens with the colour of the run stroke `k` is in.
        let start = self.stroke_lines.get(k).copied().unwrap_or(usize::MAX);
        let mut pens: Vec<(usize, Rgb)> = self.pens.iter().filter(|p| p.0 >= start).map(|&(l, c)| (l - start + 1, c)).collect();
        if let Some(&(_, c)) = self.pens.iter().rev().find(|p| p.0 < start)
            && pens.first().is_none_or(|p| p.0 != 1)
        {
            pens.insert(0, (1, c));
        }
        PageCode { text, stroke_lines, pens }
    }

    /// Stroke that line `line` belongs to (`None` for the leading pen-up).
    pub fn stroke_at(&self, line: usize) -> Option<usize> {
        self.stroke_lines.partition_point(|&s| s <= line).checked_sub(1)
    }
}

/// `emit` with the line index of every stroke start.
pub fn emit_mapped(page: &Page, d: &DeviceProfile) -> PageCode {
    emit_runs(page, &[], &|_| None, d, true)
}

/// A written page (see [`crate::plan::write`]) with its pen stops or changer macros and each
/// stroke's 字符轻重.
pub fn emit_written(w: &Written, d: &DeviceProfile) -> PageCode {
    let z = |k: usize| w.press.get(k).copied().filter(|&p| p != 0.0 && d.supports_press()).map(|p| d.pen_down_z_at(p));
    emit_runs(&w.page, &w.pens, &z, d, true)
}

/// Spacing (mm) of the 落笔校准 lines.
pub const LADDER_GAP_MM: f32 = 4.0;
/// Length (mm) of a 落笔校准 line; every fifth is longer, to count by.
pub const LADDER_LEN_MM: f32 = 10.0;

/// 落笔校准: from the current origin, one short vertical line per pen-down Z in `zs`, left to
/// right `LADDER_GAP_MM` apart, going down the paper; lines 1, 6, 11 … are half as long again so
/// they can be counted. The user picks the best line and its Z becomes the 落笔高度.
pub fn depth_ladder(zs: &[f32], d: &DeviceProfile) -> PageCode {
    let strokes = zs
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let x = i as f32 * LADDER_GAP_MM;
            let len = if i % 5 == 0 { LADDER_LEN_MM * 1.5 } else { LADDER_LEN_MM };
            vec![(x, 0.0), (x, -len)]
        })
        .collect();
    let page = Page { strokes, ..Default::default() };
    emit_runs(&page, &[], &|k| zs.get(k).copied(), d, true)
}

/// The automatic changer's macro in front of a run: put the held pen back, pick the next one.
/// `None` when the next colour has no slot (that run falls back to a manual stop).
fn changer_macro(slots: &[PenSlot], held: Option<Rgb>, next: Rgb) -> Option<String> {
    let pick = slots.iter().find(|s| s.colour == next)?;
    let drop = held.and_then(|h| slots.iter().find(|s| s.colour == h)).map_or("", |s| s.drop.as_str());
    let mut m = String::new();
    for l in drop.lines().chain(pick.pick.lines()).map(str::trim).filter(|l| !l.is_empty()) {
        m.push_str(l);
        m.push('\n');
    }
    Some(m)
}

type P = (f32, f32);

/// 笔锋: the stroke with a Z on every point of its last `len` mm, rising linearly from `z0` (pen
/// down) to `z1` at the end. A point is inserted where the tail starts. Points before the tail
/// carry no Z (the pen stays at its down position).
fn taper_points(s: &[P], len: f32, z0: f32, z1: f32) -> Vec<(P, Option<f32>)> {
    let total: f32 = s.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
    if s.len() < 2 || len <= 0.0 || total <= 0.0 {
        return s.iter().map(|&p| (p, None)).collect();
    }
    let len = len.min(total);
    let start = total - len;
    let z_at = |d: f32| z0 + (z1 - z0) * ((d - start) / len).clamp(0.0, 1.0);
    let mut out = vec![(s[0], (start <= 0.0).then(|| z_at(0.0)))];
    let mut d = 0.0;
    for w in s.windows(2) {
        let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if d < start && d + seg > start {
            let f = (start - d) / seg;
            out.push(((w[0].0 + (w[1].0 - w[0].0) * f, w[0].1 + (w[1].1 - w[0].1) * f), Some(z0)));
        }
        d += seg;
        out.push((w[1], (d >= start).then(|| z_at(d))));
    }
    out
}

/// `runs`: (stroke index, colour) where each colour run starts; empty = one pen, no changes.
/// `z_of(k)`: stroke `k`'s own pen-down Z (字符轻重, 落笔校准); `None` = the profile's.
/// `calibrate`: apply the profile's 网格落笔深度校准 (false for calibration/probe patterns).
fn emit_runs(page: &Page, runs: &[(usize, Rgb)], z_of: &dyn Fn(usize) -> Option<f32>, d: &DeviceProfile, calibrate: bool) -> PageCode {
    let slots: &[PenSlot] = match &d.pen_change {
        PenChange::Auto { slots } => slots,
        PenChange::Manual => &[],
    };
    let (mut pens, mut held) = (Vec::new(), None);
    // 笔锋 needs a Z axis that moves continuously: stepper lift only.
    let taper = d.tip_taper.filter(|_| d.device_type == DeviceType::StepperPenUp);
    let cal: Option<&DepthCalibration> = calibrate.then(|| d.depth_calibration.as_deref().filter(|c| c.applies_to(d.device_type, d.axis_map))).flatten();
    let away = if d.pen_down_z >= d.pen_up_z { 1.0 } else { -1.0 };
    let (up, down) = (d.pen_up_cmd(), d.pen_down_cmd());
    let dwell = (d.pause_after_down_s > 0.0).then(|| format!("G4 P{}", num(d.pause_after_down_s)));
    let mut g = String::new();
    let mut stroke_lines = Vec::with_capacity(page.strokes.len());
    let _ = writeln!(g, "{up} F{:.0}", d.travel_speed);
    // Lines are counted from the text (a custom pen command may span several).
    let (mut line, mut counted) = (0, 0);
    for (k, stroke) in page.strokes.iter().enumerate() {
        line += g[counted..].matches('\n').count();
        counted = g.len();
        // An empty stroke is just its pen-up line; it starts there. A pen change in front of a
        // stroke belongs to it, so resuming at the stroke replays the change.
        stroke_lines.push(line);
        if let Some(&(_, colour)) = runs.iter().find(|r| r.0 == k) {
            match changer_macro(slots, held, colour) {
                Some(m) => g.push_str(&m),
                None => pens.push((line, colour)),
            }
            held = Some(colour);
        }
        let improved = d.route.apply(stroke);
        let pts = improved.as_deref().unwrap_or(stroke);
        let own = z_of(k).filter(|_| d.device_type != DeviceType::CustomZ);
        let z_down = own.unwrap_or(d.pen_down_z);
        if let Some(cal) = cal {
            // 落笔深度校准: add the bilinear machine-grid offset to every point; taper values
            // are kept as offsets from z_down so both can be combined.
            let zs: Vec<(P, Option<f32>)> = match taper {
                Some(t) => taper_points(pts, t.len_mm, 0.0, t.z_end - z_down),
                None => pts.iter().map(|&p| (p, None)).collect(),
            };
            for (i, &(p, add)) in zs.iter().enumerate() {
                let (mx, my) = if d.axis_map.is_identity() { p } else { d.axis_map.apply(p) };
                let z = z_down + away * cal.offset_depth(mx, my) + add.unwrap_or(0.0);
                if i == 0 {
                    let _ = writeln!(g, "G0 X{mx:.3} Y{my:.3}");
                    let _ = writeln!(g, "G1G90 Z{} F{:.0}", num(z), d.travel_speed);
                    if let Some(w) = &dwell {
                        let _ = writeln!(g, "{w}");
                    }
                    let _ = writeln!(g, "G1 X{mx:.3} Y{my:.3} F{:.0}", d.write_speed);
                } else {
                    let _ = writeln!(g, "G1 X{mx:.3} Y{my:.3} Z{} F{:.0}", num(z), d.write_speed);
                }
            }
            let _ = writeln!(g, "{up} F{:.0}", d.travel_speed);
            continue;
        }
        let down: std::borrow::Cow<str> = match own {
            Some(z) => format!("G1G90 Z{}", num(z)).into(),
            None => down.as_str().into(),
        };
        let tapered = taper.map(|t| taper_points(pts, t.len_mm, z_down, t.z_end));
        let zs: Vec<(P, Option<f32>)> = match tapered {
            Some(v) => v,
            None => pts.iter().map(|&p| (p, None)).collect(),
        };
        for (i, &(p, z)) in zs.iter().enumerate() {
            let (mx, my) = if d.axis_map.is_identity() { p } else { d.axis_map.apply(p) };
            if i == 0 {
                let _ = writeln!(g, "G0 X{mx:.3} Y{my:.3}");
                let _ = writeln!(g, "{down} F{:.0}", d.travel_speed);
                if let Some(w) = &dwell {
                    let _ = writeln!(g, "{w}");
                }
            }
            match z {
                Some(z) => _ = writeln!(g, "G1 X{mx:.3} Y{my:.3} Z{} F{:.0}", num(z), d.write_speed),
                None => _ = writeln!(g, "G1 X{mx:.3} Y{my:.3} F{:.0}", d.write_speed),
            }
        }
        // Unconditional (even for an empty stroke) to stay byte-identical with the original.
        let _ = writeln!(g, "{up} F{:.0}", d.travel_speed);
    }
    PageCode { text: g, stroke_lines, pens }
}

/// 深度校准探针: one short line per level at each grid station; `levels` are depth offsets
/// (mm, positive = deeper) around `d.pen_down_z`, from shallow to deep. Calibration and taper
/// are disabled so the pattern measures raw depth against the current base.
pub const DEPTH_PROBE_GAP_MM: f32 = 2.0;
pub const DEPTH_PROBE_LINE_MM: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeStation {
    pub x: f32,
    pub y: f32,
    /// Horizontal direction of the probe lines (inward from the frame edge: +1 or -1).
    pub dir_x: f32,
    /// Vertical stacking direction of the levels (inward: +1 or -1).
    pub dir_y: f32,
}

/// 3×3 (or `cols × rows`) probe stations at 0%/50%/100% of the writable frame in work coords,
/// with lines extending inward so no inset is needed. Logical coords before `AxisMap`.
pub fn probe_stations(sheet: &crate::Sheet, origin: penkaku_core::profile::Origin, cols: usize, rows: usize) -> Vec<ProbeStation> {
    let (w, h) = sheet.frame();
    let (ox, oy) = sheet.origin_point(origin);
    let (left, top) = (0.0 - ox, 0.0 - oy);
    (0..rows)
        .flat_map(|r| {
            let fy = if rows <= 1 { 0.5 } else { r as f32 / (rows - 1) as f32 };
            (0..cols).map(move |c| {
                let fx = if cols <= 1 { 0.5 } else { c as f32 / (cols - 1) as f32 };
                let dir_x = if cols > 1 && c == cols - 1 { -1.0 } else { 1.0 };
                let dir_y = if rows > 1 && r == rows - 1 { 1.0 } else { -1.0 };
                ProbeStation { x: left + fx * w, y: top - fy * h, dir_x, dir_y }
            })
        })
        .collect()
}

/// G-code for the depth calibration probe: at every station, `levels.len()` short lines stacked
/// inward, drawn shallow to deep. Numbering is always top-to-bottom 1..9: the bottom row stacks
/// inward (upwards), so its level positions are reversed while strokes are still emitted
/// shallow-to-deep. Ignores path planning, route smoothing, existing depth calibration and taper.
pub fn depth_probe(stations: &[ProbeStation], levels: &[f32], d: &DeviceProfile) -> PageCode {
    let mut strokes = Vec::with_capacity(stations.len() * levels.len());
    let mut offsets = Vec::with_capacity(strokes.capacity());
    for s in stations {
        for (i, &level) in levels.iter().enumerate() {
            let len = if i % 4 == 0 { DEPTH_PROBE_LINE_MM * 1.5 } else { DEPTH_PROBE_LINE_MM };
            let slot = if s.dir_y > 0.0 { levels.len() - 1 - i } else { i };
            let y = s.y + s.dir_y * slot as f32 * DEPTH_PROBE_GAP_MM;
            strokes.push(vec![(s.x, y), (s.x + s.dir_x * len, y)]);
            offsets.push(level);
        }
    }
    let mut profile = d.clone();
    profile.tip_taper = None;
    profile.depth_calibration = None;
    // The probe is a fixed station-major pattern: no path reordering and no route smoothing /
    // resampling may change the order or shape of its marker lines.
    profile.path_plan = Default::default();
    profile.route = Default::default();
    let away = if profile.pen_down_z >= profile.pen_up_z { 1.0 } else { -1.0 };
    let z = move |k: usize| offsets.get(k).map(|&off| profile.pen_down_z + away * off);
    emit_runs(&Page { strokes, ..Default::default() }, &[], &z, &profile, false)
}

/// 深度校准验证: write a short multi-character sample (more strokes than 永, smaller size) at
/// the 3×3 regions, aligned toward the outer edges of the writable frame so calibration is
/// checked near the edges/corners as well as the centre. Falls back to a crossed mark when no
/// sample glyph is available. The current calibration is applied to every point.
fn verify_strokes(sheet: &crate::Sheet, origin: penkaku_core::profile::Origin, font: &(impl Glyphs + ?Sized)) -> Vec<Stroke> {
    let (w, h) = sheet.frame();
    let (ox, oy) = sheet.origin_point(origin);
    let (left, top) = (0.0 - ox, 0.0 - oy);
    let (right, bottom) = (left + w, top - h);
    let (cw, ch) = (w / 3.0, h / 3.0);
    let margin = 2.0f32.min(cw * 0.08).min(ch * 0.08).max(0.5);
    let max_h = (cw.min(ch) * 0.24).clamp(4.0, 12.0);
    let max_w = (cw - 2.0 * margin).max(4.0);

    let glyphs: Vec<&Glyph> = ["乌蒙地插", "乌蒙", "永", "一"]
        .into_iter()
        .find_map(|text| {
            let gs: Vec<&Glyph> = text.chars().filter_map(|c| font.glyph(c, c as u64)).filter(|g| g.strokes.iter().any(|st| !st.is_empty())).collect();
            (!gs.is_empty()).then_some(gs)
        })
        .unwrap_or_default();

    let mut strokes: Vec<Stroke> = Vec::new();
    if !glyphs.is_empty() {
        let mut raw: Vec<Stroke> = Vec::new();
        let (mut cursor, mut x0, mut y0, mut x1, mut y1) = (0.0f32, f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for g in &glyphs {
            for st in &g.strokes {
                if st.is_empty() {
                    continue;
                }
                let line: Stroke = st.iter().map(|&(x, y)| (cursor + x, y)).collect();
                for &(x, y) in &line {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
                raw.push(line);
            }
            cursor += g.advance.max(0.0);
        }
        if x1.is_finite() && y1.is_finite() && (x1 - x0) + (y1 - y0) > 1e-3 {
            let (bw, bh) = (x1 - x0, y1 - y0);
            let scale = (max_h / bh.max(1e-3)).min(max_w / bw.max(1e-3));
            let (sw, sh) = (bw * scale, bh * scale);
            for r in 0..3 {
                for c in 0..3 {
                    let left_x = match c {
                        0 => left + margin,
                        2 => right - margin - sw,
                        _ => left + (c as f32 + 0.5) * cw - sw / 2.0,
                    };
                    let top_y = match r {
                        0 => top - margin,
                        2 => bottom + margin + sh,
                        _ => top - (r as f32 + 0.5) * ch + sh / 2.0,
                    };
                    for line in &raw {
                        strokes.push(line.iter().map(|&(x, y)| (left_x + (x - x0) * scale, top_y - (y - y0) * scale)).collect());
                    }
                }
            }
        }
    }
    if strokes.is_empty() {
        let r = (max_h * 0.35).max(1.0);
        for row in 0..3 {
            for col in 0..3 {
                let cx = match col {
                    0 => left + margin + r,
                    2 => right - margin - r,
                    _ => left + (col as f32 + 0.5) * cw,
                };
                let cy = match row {
                    0 => top - margin - r,
                    2 => bottom + margin + r,
                    _ => top - (row as f32 + 0.5) * ch,
                };
                strokes.extend([
                    vec![(cx - r, cy), (cx + r, cy)],
                    vec![(cx, cy - r), (cx, cy + r)],
                    vec![(cx - r, cy + r), (cx + r, cy - r)],
                    vec![(cx - r, cy - r), (cx + r, cy + r)],
                ]);
            }
        }
    }
    strokes
}

pub fn depth_verify(sheet: &crate::Sheet, origin: penkaku_core::profile::Origin, font: &(impl Glyphs + ?Sized), d: &DeviceProfile) -> PageCode {
    let strokes = verify_strokes(sheet, origin, font);
    let mut profile = d.clone();
    profile.tip_taper = None;
    profile.route = Default::default();
    emit_runs(&Page { strokes, ..Default::default() }, &[], &|_| None, &profile, true)
}

/// A self-contained program for the SD card (上传SD卡书写): mm and absolute mode first, then the
/// page body, then pen up and back to the origin, as a streamed job ends.
pub fn standalone(body: &str, d: &DeviceProfile) -> String {
    let mut g = String::from("G21\nG90\n");
    g.push_str(body);
    let _ = writeln!(g, "{} F{:.0}", d.pen_up_cmd(), d.travel_speed);
    let _ = writeln!(g, "{}", penkaku_core::profile::PARK);
    g
}

/// All pages back to back, for single-sheet output (CLI). Multi-page jobs should stream
/// `emit` per page with a sheet change in between.
pub fn emit_document(doc: &Document, d: &DeviceProfile) -> String {
    let mut out = String::new();
    for (i, page) in doc.pages.iter().enumerate() {
        let body = emit(page, d);
        // Pages after the first skip their leading pen-up: the previous page ended pen-up.
        out.push_str(if i == 0 { &body } else { body.split_once('\n').map_or("", |(_, rest)| rest) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use penkaku_core::profile::AxisMap;

    fn page() -> Page {
        Page { strokes: vec![vec![(10.0, 50.0), (10.0, 48.0)]], ..Default::default() }
    }

    #[test]
    fn emits_pen_cycle() {
        let out = emit(&page(), &DeviceProfile::default());
        assert_eq!(
            out,
            "G1G90 Z0 F8000\nG0 X10.000 Y50.000\nG1G90 Z2 F8000\nG1 X10.000 Y50.000 F3000\n\
             G1 X10.000 Y48.000 F3000\nG1G90 Z0 F8000\n"
        );
    }

    fn two_colour_page() -> Written {
        let s = |x: f32| vec![(x, 0.0), (x + 1.0, 0.0)];
        Written { page: Page { strokes: vec![s(0.0), s(2.0), s(4.0)], ..Default::default() }, pens: vec![(0, [0, 0, 0]), (2, [255, 0, 0])], press: vec![] }
    }

    #[test]
    fn tip_taper_lifts_along_the_tail_only() {
        use penkaku_core::profile::TipTaper;
        let line = Page { strokes: vec![vec![(0.0, 0.0), (4.0, 0.0)]], ..Default::default() };
        let d = DeviceProfile { tip_taper: Some(TipTaper { len_mm: 1.0, z_end: 0.5 }), ..Default::default() };
        let out = emit(&line, &d);
        let g1: Vec<&str> = out.lines().filter(|l| l.starts_with("G1 X")).collect();
        assert_eq!(g1, ["G1 X0.000 Y0.000 F3000", "G1 X3.000 Y0.000 Z2 F3000", "G1 X4.000 Y0.000 Z0.5 F3000"]);
        // Z only falls towards the pen-up height along the tail.
        let pts = taper_points(&[(0.0, 0.0), (1.0, 0.0), (1.5, 0.0), (2.0, 0.0)], 1.5, 2.0, 0.5);
        let zs: Vec<f32> = pts.iter().filter_map(|p| p.1).collect();
        assert!(zs.windows(2).all(|w| w[1] <= w[0]) && zs.first() == Some(&2.0) && zs.last() == Some(&0.5), "{pts:?}");
        // Off, or not a stepper: unchanged.
        assert_eq!(emit(&line, &DeviceProfile { device_type: DeviceType::ServoPenUp, ..d.clone() }), emit(&line, &DeviceProfile { device_type: DeviceType::ServoPenUp, ..Default::default() }));
    }

    #[test]
    fn press_moves_each_strokes_pen_down_z() {
        let mut w = two_colour_page();
        w.pens.clear();
        w.page.stroke_chars = vec![0, 1, 2];
        let w = w.with_press(&[0.0, 1.0, -2.0]);
        let downs = |d: &DeviceProfile| emit_written(&w, d).text.lines().filter(|l| l.starts_with("G1G90 Z") && !l.starts_with(&format!("{} ", d.pen_up_cmd()))).map(str::to_owned).collect::<Vec<_>>();
        // Standard at Z2; 更重Ⅰ 0.2 deeper; 更轻Ⅱ 0.4 shallower.
        assert_eq!(downs(&DeviceProfile::default()), ["G1G90 Z2 F8000", "G1G90 Z2.2 F8000", "G1G90 Z1.6 F8000"]);
        // An inverted lift (down below up) presses the other way; custom pens ignore 轻重.
        let inv = DeviceProfile { pen_up_z: 5.0, pen_down_z: 2.0, ..Default::default() };
        assert_eq!(downs(&inv), ["G1G90 Z2 F8000", "G1G90 Z1.8 F8000", "G1G90 Z2.4 F8000"]);
        let custom = DeviceProfile { device_type: DeviceType::CustomZ, ..Default::default() };
        assert_eq!(emit_written(&w, &custom).text, emit(&w.page, &custom));
        // All standard: no press vector, byte-identical output.
        assert!(w.clone().with_press(&[0.0; 3]).press.is_empty());
    }

    fn grid_calibration() -> DepthCalibration {
        use penkaku_core::profile::AxisMap as Map;
        DepthCalibration {
            version: 1,
            device: "测试机".into(),
            axis_map: Map::default(),
            xs: vec![0.0, 100.0],
            ys: vec![-100.0, 0.0],
            depths: vec![vec![0.0, 0.2], vec![0.0, 0.1]],
        }
    }

    #[test]
    fn depth_calibration_adds_bilinear_z_to_each_point() {
        let page = Page { strokes: vec![vec![(0.0, 0.0), (100.0, 0.0)]], ..Default::default() };
        let d = DeviceProfile { depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        let out = emit(&page, &d);
        assert_eq!(
            out,
            "G1G90 Z0 F8000\nG0 X0.000 Y0.000\nG1G90 Z2 F8000\nG1 X0.000 Y0.000 F3000\n\
             G1 X100.000 Y0.000 Z2.1 F3000\nG1G90 Z0 F8000\n"
        );
        // Enabled only for a matching stepper lift.
        let servo = DeviceProfile { device_type: DeviceType::ServoPenUp, depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        assert_eq!(emit(&page, &servo), emit(&page, &DeviceProfile::default()));
        let mismatch = DeviceProfile {
            axis_map: AxisMap { invert_x: true, ..Default::default() },
            depth_calibration: Some(Box::new(grid_calibration())),
            ..Default::default()
        };
        assert_eq!(emit(&page, &mismatch), emit(&page, &DeviceProfile { axis_map: AxisMap { invert_x: true, ..Default::default() }, ..Default::default() }));
        // Inverted lift: a deeper offset moves the Z value the other way.
        let inv = DeviceProfile { pen_up_z: 5.0, pen_down_z: 2.0, depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        assert!(emit(&page, &inv).contains("G1 X100.000 Y0.000 Z1.9 F3000"), "{}", emit(&page, &inv));
    }

    #[test]
    fn depth_calibration_stacks_on_press_and_taper() {
        let mut w = two_colour_page();
        w.pens.clear();
        w.page.strokes = vec![vec![(0.0, 0.0), (100.0, 0.0)]];
        w.page.stroke_chars = vec![0];
        let w = w.with_press(&[1.0]);
        // press +0.2 (base 2.2) and grid +0.1 at the end; no taper.
        let d = DeviceProfile { depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        let out = emit_written(&w, &d).text;
        assert!(out.contains("G1G90 Z2.2 F8000"), "{out}");
        assert!(out.contains("G1 X100.000 Y0.000 Z2.3 F3000"), "{out}");
        // Taper offsets combine with the grid offset (tail rises by 1.5 mm).
        use penkaku_core::profile::TipTaper;
        let dt = DeviceProfile { depth_calibration: Some(Box::new(grid_calibration())), tip_taper: Some(TipTaper { len_mm: 1.0, z_end: 0.5 }), ..Default::default() };
        let out = emit_written(&w, &dt).text;
        assert!(out.contains("G1G90 Z2.2 F8000"), "{out}");
        assert!(out.contains("Z0.6"), "{out}");
        assert!(out.contains("Z2.299"), "{out}");
    }

    #[test]
    fn depth_probe_draws_9_by_9_ignore_calibration_and_stack_inward() {
        use penkaku_core::profile::Origin;
        let levels = penkaku_core::depth::depth_probe_levels();
        assert_eq!(levels.len(), 9);
        assert_eq!((levels[0], levels[4], levels[8]), (-0.8, 0.0, 0.8));
        let sheet = crate::Sheet { paper: (160.0, 200.0), margins: (10.0, 10.0, 10.0, 10.0) };
        let stations = probe_stations(&sheet, Origin::Frame, 3, 3);
        assert_eq!(stations.len(), 9);
        assert_eq!(stations[0], ProbeStation { x: 0.0, y: 0.0, dir_x: 1.0, dir_y: -1.0 });
        assert_eq!(stations[2], ProbeStation { x: 140.0, y: 0.0, dir_x: -1.0, dir_y: -1.0 });
        assert_eq!(stations[8], ProbeStation { x: 140.0, y: -180.0, dir_x: -1.0, dir_y: 1.0 });
        let d = DeviceProfile { depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        let pc = depth_probe(&stations, &levels, &d);
        assert_eq!(pc.stroke_lines.len(), 81);
        let plain = DeviceProfile { depth_calibration: None, ..d.clone() };
        assert_eq!(pc.text, depth_probe(&stations, &levels, &plain).text, "probe ignores saved calibration");
        let downs: Vec<&str> = pc.text.lines().filter(|l| l.starts_with("G1G90 Z") && !l.starts_with("G1G90 Z0 ")).collect();
        assert_eq!(downs.len(), 81);
        assert_eq!(downs[0], "G1G90 Z1.2 F8000");
        assert_eq!(downs[4], "G1G90 Z2 F8000");
        assert_eq!(downs[8], "G1G90 Z2.8 F8000");
    }

    #[test]
    fn depth_probe_ignores_path_plan_and_route_smoothing() {
        use penkaku_core::path::{RouteImprove, RouteMode};
        use penkaku_core::profile::PathPlan;
        let sheet = crate::Sheet { paper: (160.0, 200.0), margins: (10.0, 10.0, 10.0, 10.0) };
        let stations = probe_stations(&sheet, penkaku_core::profile::Origin::Frame, 3, 3);
        let levels = penkaku_core::depth::depth_probe_levels();
        let plain = DeviceProfile::default();
        let mut d = plain.clone();
        d.path_plan = PathPlan::Nearest;
        d.route = RouteImprove { mode: RouteMode::Uniform, value: 0.2 };
        let pc = depth_probe(&stations, &levels, &d);
        assert_eq!(pc.text, depth_probe(&stations, &levels, &plain).text);
        assert_eq!(pc.stroke_lines, depth_probe(&stations, &levels, &plain).stroke_lines);
        // Fixed order: stations row-major, levels shallow -> deep (longer markers on 1/5/9).
        let g0: Vec<&str> = pc.text.lines().filter(|l| l.starts_with("G0 ")).collect();
        assert_eq!(g0.len(), 81);
        assert_eq!(g0[0], "G0 X0.000 Y0.000", "top-left level 1 starts at the top edge");
        // Bottom row stacks upward but numbering still reads top-to-bottom 1..9.
        assert_eq!(g0[54], "G0 X0.000 Y-164.000", "bottom-left level 1 is at the top of its stack");
        assert_eq!(g0[62], "G0 X0.000 Y-180.000", "bottom-left level 9 is at the bottom edge");
        assert!(pc.text.lines().filter(|l| l.starts_with("G1 X")).count() == 81 * 2, "2 points per line, no resampling");
    }

    #[test]
    fn depth_verify_writes_multi_char_samples_near_frame_edges_with_calibration() {
        use penkaku_core::font::{Font, Glyph};
        use penkaku_core::profile::Origin;
        use std::collections::HashMap;
        let sheet = crate::Sheet { paper: (160.0, 200.0), margins: (10.0, 10.0, 10.0, 10.0) };
        let glyph = Glyph { advance: 5.0, strokes: vec![vec![(0.0, 0.0), (5.0, 0.0)], vec![(2.0, 1.0), (2.0, 4.0)]] };
        let font = Font { glyphs: HashMap::from([('乌', glyph.clone()), ('蒙', glyph)]) };
        let strokes = verify_strokes(&sheet, Origin::Frame, &font);
        assert_eq!(strokes.len(), 36, "9 sites × 2 chars × 2 strokes");
        let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in strokes.iter().flatten() {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        // Outer samples sit ~2 mm inside the writable frame edges (not region centres).
        assert!((x0 - 2.0).abs() < 1e-3 && (x1 - 138.0).abs() < 1e-3, "{x0}..{x1}");
        assert!((y0 + 178.0).abs() < 1e-3 && (y1 + 2.0).abs() < 1e-3, "{y0}..{y1}");
        let d = DeviceProfile { depth_calibration: Some(Box::new(grid_calibration())), ..Default::default() };
        let pc = depth_verify(&sheet, Origin::Frame, &font, &d);
        assert_eq!(pc.stroke_lines.len(), 36);
        assert!(pc.text.lines().any(|l| l.starts_with("G1 X") && l.contains(" Z2.")), "calibration applied");
        // Missing glyphs fall back to a crossed mark: 9 × 4 strokes.
        let empty = Font::default();
        assert_eq!(verify_strokes(&sheet, Origin::Frame, &empty).len(), 36);
    }

    #[test]
    fn depth_ladder_draws_one_line_per_depth() {
        let d = DeviceProfile::default();
        let pc = depth_ladder(&[1.0, 1.5, 2.0, 2.5, 3.0, 3.5], &d);
        let downs: Vec<&str> = pc.text.lines().filter(|l| l.starts_with("G1G90 Z") && !l.starts_with("G1G90 Z0 ")).collect();
        assert_eq!(downs, ["G1G90 Z1 F8000", "G1G90 Z1.5 F8000", "G1G90 Z2 F8000", "G1G90 Z2.5 F8000", "G1G90 Z3 F8000", "G1G90 Z3.5 F8000"]);
        assert_eq!(pc.stroke_lines.len(), 6);
        // Lines 1 and 6 are the long counting lines; the pen ends up.
        assert!(pc.text.contains("G1 X0.000 Y-15.000") && pc.text.contains("G1 X20.000 Y-15.000") && pc.text.contains("G1 X4.000 Y-10.000"));
        assert!(pc.text.ends_with("G1G90 Z0 F8000\n"));
    }

    #[test]
    fn standalone_program_sets_modes_and_parks() {
        let d = DeviceProfile::default();
        let g = standalone(&emit(&page(), &d), &d);
        assert!(g.starts_with("G21\nG90\nG1G90 Z0 F8000\nG0 X10.000"), "{g}");
        assert!(g.ends_with("G1G90 Z0 F8000\nG1G90 Z0 F8000\nG90G0 X0Y0\n"), "{g}");
    }

    #[test]
    fn manual_changer_stops_at_each_run() {
        let pc = emit_written(&two_colour_page(), &DeviceProfile::default());
        assert_eq!(pc.pens, vec![(1, [0, 0, 0]), (pc.stroke_lines[2], [255, 0, 0])]);
        assert_eq!(pc.text, emit(&two_colour_page().page, &DeviceProfile::default()), "manual stops add no G-code");
        // Resuming inside the black run asks for black first; at the red run, for red.
        assert_eq!(pc.from_stroke(1).pens, vec![(1, [0, 0, 0]), (6, [255, 0, 0])]);
        assert_eq!(pc.from_stroke(2).pens, vec![(1, [255, 0, 0])]);
    }

    #[test]
    fn auto_changer_writes_macros_instead_of_stops() {
        use penkaku_core::profile::PenSlot;
        let slot = |c: Rgb, n: u8| PenSlot { colour: c, pick: format!("M800 P{n}"), drop: format!("M801 P{n}") };
        let d = DeviceProfile { pen_change: PenChange::Auto { slots: vec![slot([0, 0, 0], 1), slot([255, 0, 0], 2)] }, ..Default::default() };
        let pc = emit_written(&two_colour_page(), &d);
        assert!(pc.pens.is_empty());
        let lines: Vec<&str> = pc.text.lines().collect();
        assert_eq!(lines[pc.stroke_lines[0]], "M800 P1");
        assert_eq!(&lines[pc.stroke_lines[2]..pc.stroke_lines[2] + 3], ["M801 P1", "M800 P2", "G0 X4.000 Y0.000"]);
        // A colour without a slot falls back to a manual stop.
        let d1 = DeviceProfile { pen_change: PenChange::Auto { slots: vec![slot([0, 0, 0], 1)] }, ..Default::default() };
        assert_eq!(emit_written(&two_colour_page(), &d1).pens.len(), 1);
    }

    #[test]
    fn resume_map_restarts_with_identical_tail() {
        let page = Page { strokes: vec![vec![(1.0, 1.0), (2.0, 1.0)], vec![], vec![(3.0, 3.0)]], ..Default::default() };
        let d = DeviceProfile { pause_after_down_s: 0.5, ..Default::default() };
        let pc = emit_mapped(&page, &d);
        assert_eq!(pc.text, emit(&page, &d));
        let lines: Vec<&str> = pc.text.lines().collect();
        // pen-up, [G0, down, dwell, G1, G1, up], [up], [G0, down, dwell, G1, up]
        assert_eq!(pc.stroke_lines, vec![1, 7, 8]);
        assert!(lines[pc.stroke_lines[2]].starts_with("G0 X3.000"));
        assert_eq!(pc.from_stroke(0), pc);
        let tail = pc.from_stroke(1);
        assert_eq!(tail.text, format!("{}\n{}\n", lines[0], lines[7..].join("\n")));
        assert_eq!(tail.stroke_lines, vec![1, 2]);
        assert_eq!(pc.from_stroke(3).text, "G1G90 Z0 F8000\n");
        assert_eq!((pc.stroke_at(0), pc.stroke_at(1), pc.stroke_at(6), pc.stroke_at(7), pc.stroke_at(12)), (None, Some(0), Some(0), Some(1), Some(2)));
    }

    #[test]
    fn route_smoothing_keeps_the_resume_map_per_stroke() {
        use penkaku_core::path::{RouteImprove, RouteMode};
        let wiggly: Vec<(f32, f32)> = (0..=20).map(|i| (i as f32 * 0.5, if i % 2 == 0 { 0.0 } else { 0.01 })).collect();
        let page = Page { strokes: vec![wiggly.clone(), vec![(3.0, 3.0), (4.0, 3.0)]], ..Default::default() };
        let d = DeviceProfile { route: RouteImprove { mode: RouteMode::Simplify, value: 0.02 }, ..Default::default() };
        let pc = emit_mapped(&page, &d);
        // First stroke shrinks to its two endpoints: pen-up, [G0, down, G1, G1, up], [G0, …].
        assert_eq!(pc.stroke_lines, vec![1, 6]);
        assert!(pc.text.lines().nth(6).unwrap().starts_with("G0 X3.000"));
        assert!(pc.text.lines().count() < emit(&page, &DeviceProfile::default()).lines().count());
        assert_eq!(pc.from_stroke(1).text.lines().nth(1), Some("G0 X3.000 Y3.000"));
    }

    #[test]
    fn empty_page_is_just_pen_up() {
        assert_eq!(emit(&Page::default(), &DeviceProfile::default()), "G1G90 Z0 F8000\n");
    }

    #[test]
    fn z_heights_dwell_and_custom_commands() {
        let d = DeviceProfile { pen_up_z: 0.5, pen_down_z: 3.25, pause_after_down_s: 0.2, ..Default::default() };
        let out = emit(&page(), &d);
        assert!(out.starts_with("G1G90 Z0.5 F8000\nG0 X10.000 Y50.000\nG1G90 Z3.25 F8000\nG4 P0.2\nG1 X10.000"), "{out}");
        let c = DeviceProfile { device_type: DeviceType::CustomZ, pen_up: "M5".into(), pen_down: "M3 S90".into(), ..Default::default() };
        assert_eq!((c.pen_up_cmd(), c.pen_down_cmd()), ("M5".to_string(), "M3 S90".to_string()));
    }

    #[test]
    fn axis_map_swaps_and_inverts() {
        let d = DeviceProfile { axis_map: AxisMap { swap_xy: true, invert_x: true, invert_y: false }, ..Default::default() };
        let out = emit(&page(), &d);
        assert!(out.contains("G0 X-50.000 Y10.000"), "{out}");
    }
}
