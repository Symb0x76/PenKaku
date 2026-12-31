//! 落笔深度校准: a machine-specific 2-D grid of depth offsets (mm, positive = deeper) in work
//! coordinates after [`AxisMap`]. Writing looks the offset up bilinearly; the grid is normalized so
//! the work origin (where the single-point 落笔校准 sets `pen_down_z`) has zero offset, letting a
//! new pen reuse the same machine grid and only recalibrate `pen_down_z`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::profile::{AxisMap, DeviceType};
use crate::{Error, Result};

/// File name stored next to settings.toml.
pub const DEPTH_CALIBRATION_FILE: &str = "depth_calibration.toml";
/// 探针档位: 9 levels, 0.2 mm apart, -0.8..=+0.8 mm around the current base depth.
pub const DEPTH_PROBE_STEP_MM: f32 = 0.2;
pub const DEPTH_PROBE_LEVELS: usize = 9;

pub fn depth_probe_levels() -> Vec<f32> {
    let half = (DEPTH_PROBE_LEVELS / 2) as i32;
    (-half..=half).map(|k| (k as f32 * DEPTH_PROBE_STEP_MM * 1000.0).round() / 1000.0).collect()
}

/// One machine's relative pen-depth field. `depths[row][col]` is the depth offset (mm) at
/// `(xs[col], ys[row])`, positive = deeper; `xs` / `ys` are strictly increasing machine work
/// coordinates. The field is normalized so its interpolation at (0, 0) is 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DepthCalibration {
    pub version: u32,
    pub device: String,
    pub axis_map: AxisMap,
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
    pub depths: Vec<Vec<f32>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct File {
    version: u32,
    device: String,
    axis_map: AxisMap,
    xs: Vec<f32>,
    ys: Vec<f32>,
    rows: Vec<FileRow>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FileRow {
    values: Vec<f32>,
}

impl DepthCalibration {
    /// Build a normalized grid from typed probe points `(machine_x, machine_y, raw_depth_mm)`
    /// measured relative to the current `pen_down_z`. Returns `(grid, r0)` where `r0` is the raw
    /// depth offset at the work origin that was subtracted from every node (so the caller can
    /// adjust `pen_down_z` by `away * r0` if it wants the current pen depth unchanged).
    pub fn from_probe(device: impl Into<String>, axis_map: AxisMap, points: &[(f32, f32, f32)]) -> Result<(Self, f32)> {
        let mut xs: Vec<f32> = points.iter().map(|p| p.0).collect();
        let mut ys: Vec<f32> = points.iter().map(|p| p.1).collect();
        if points.iter().any(|p| !p.0.is_finite() || !p.1.is_finite() || !p.2.is_finite()) {
            return Err(Error::Config("深度校准采样点包含非有限数值".into()));
        }
        sort_dedup(&mut xs);
        sort_dedup(&mut ys);
        if xs.len() < 2 || ys.len() < 2 || xs.len() * ys.len() != points.len() {
            return Err(Error::Config(format!("深度校准采样点不是完整规则网格（{}×{}，共 {} 点）", xs.len(), ys.len(), points.len())));
        }
        let mut depths = vec![vec![None; xs.len()]; ys.len()];
        for &(x, y, d) in points {
            let xi = nearest_index(&xs, x).ok_or_else(|| Error::Config("深度校准 X 坐标不匹配".into()))?;
            let yi = nearest_index(&ys, y).ok_or_else(|| Error::Config("深度校准 Y 坐标不匹配".into()))?;
            if depths[yi][xi].replace(d).is_some() {
                return Err(Error::Config("深度校准采样点重复".into()));
            }
        }
        let mut depths: Vec<Vec<f32>> = depths.into_iter().map(|row| row.into_iter().map(|d| d.unwrap_or(0.0)).collect()).collect();
        let mut cal = DepthCalibration { version: 1, device: device.into(), axis_map, xs, ys, depths: Vec::new() };
        cal.depths = depths.clone();
        let r0 = cal.interpolate_extrapolated(0.0, 0.0);
        for row in &mut depths {
            for d in row {
                *d -= r0;
            }
        }
        cal.depths = depths;
        cal.validate()?;
        Ok((cal, r0))
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(Error::Config(format!("不支持的深度校准版本 {}", self.version)));
        }
        if self.xs.len() < 2 || self.ys.len() < 2 {
            return Err(Error::Config("深度校准网格至少需要 2×2".into()));
        }
        if self.depths.len() != self.ys.len() || self.depths.iter().any(|r| r.len() != self.xs.len()) {
            return Err(Error::Config("深度校准网格行列数与坐标不一致".into()));
        }
        if self.xs.iter().chain(&self.ys).any(|v| !v.is_finite())
            || !self.xs.windows(2).all(|w| w[0] < w[1])
            || !self.ys.windows(2).all(|w| w[0] < w[1])
        {
            return Err(Error::Config("深度校准网格坐标必须严格递增".into()));
        }
        if self.depths.iter().flatten().any(|d| !d.is_finite() || d.abs() > 5.0) {
            return Err(Error::Config("深度校准数值超出合理范围（±5 mm）".into()));
        }
        Ok(())
    }

    /// 在当前 profile 下读取该校准（只接受匹配的步进抬笔与轴映射）。
    pub fn applies_to(&self, device_type: DeviceType, axis_map: AxisMap) -> bool {
        device_type == DeviceType::StepperPenUp && self.axis_map == axis_map
    }

    /// Depth offset (mm, positive = deeper) at machine work `(x, y)`, bilinearly interpolated and
    /// clamped to the nearest boundary outside the grid.
    pub fn offset_depth(&self, x: f32, y: f32) -> f32 {
        let (xi, tx) = cell(&self.xs, x.clamp(self.xs[0], self.xs[self.xs.len() - 1]));
        let (yi, ty) = cell(&self.ys, y.clamp(self.ys[0], self.ys[self.ys.len() - 1]));
        let (a, b) = (self.depths[yi][xi], self.depths[yi][xi + 1]);
        let (c, d) = (self.depths[yi + 1][xi], self.depths[yi + 1][xi + 1]);
        let top = a + (b - a) * tx;
        let bottom = c + (d - c) * tx;
        top + (bottom - top) * ty
    }

    /// Bilinear with linear extrapolation outside the grid; used only to normalize the grid
    /// against the work origin.
    fn interpolate_extrapolated(&self, x: f32, y: f32) -> f32 {
        let (xi, tx) = cell(&self.xs, x);
        let (yi, ty) = cell(&self.ys, y);
        let (a, b) = (self.depths[yi][xi], self.depths[yi][xi + 1]);
        let (c, d) = (self.depths[yi + 1][xi], self.depths[yi + 1][xi + 1]);
        let top = a + (b - a) * tx;
        let bottom = c + (d - c) * tx;
        top + (bottom - top) * ty
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = File {
            version: self.version,
            device: self.device.clone(),
            axis_map: self.axis_map,
            xs: self.xs.clone(),
            ys: self.ys.clone(),
            rows: self.depths.iter().map(|r| FileRow { values: r.clone() }).collect(),
        };
        let text = toml::to_string_pretty(&file).map_err(|e| Error::Config(e.to_string()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let f: File = toml::from_str(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        let cal = DepthCalibration { version: f.version, device: f.device, axis_map: f.axis_map, xs: f.xs, ys: f.ys, depths: f.rows.into_iter().map(|r| r.values).collect() };
        cal.validate()?;
        Ok(cal)
    }
}

fn sort_dedup(v: &mut Vec<f32>) {
    v.sort_by(f32::total_cmp);
    v.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
}

fn nearest_index(v: &[f32], x: f32) -> Option<usize> {
    v.iter().position(|&q| (q - x).abs() < 1e-3)
}

/// Cell index and local `t` (may be outside 0..=1 for extrapolation).
fn cell(xs: &[f32], x: f32) -> (usize, f32) {
    let last = xs.len() - 2;
    if x <= xs[0] {
        (0, (x - xs[0]) / (xs[1] - xs[0]))
    } else if x >= xs[xs.len() - 1] {
        (last, (x - xs[last]) / (xs[last + 1] - xs[last]))
    } else {
        let i = xs.partition_point(|&q| q <= x).saturating_sub(1).min(last);
        (i, (x - xs[i]) / (xs[i + 1] - xs[i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> DepthCalibration {
        let mut c = DepthCalibration {
            version: 1,
            device: "测试机".into(),
            axis_map: AxisMap::default(),
            xs: vec![0.0, 50.0, 100.0],
            ys: vec![-100.0, -50.0, 0.0],
            depths: vec![vec![0.0; 3]; 3],
        };
        c.depths = vec![
            vec![-0.2, 0.0, 0.2],
            vec![-0.1, 0.1, 0.3],
            vec![0.0, 0.2, 0.4],
        ];
        c
    }

    #[test]
    fn bilinear_interpolates_nodes_centers_and_clamps() {
        let c = grid();
        assert_eq!(c.offset_depth(0.0, 0.0), 0.0);
        assert_eq!(c.offset_depth(100.0, 0.0), 0.4);
        assert!((c.offset_depth(25.0, 0.0) - 0.1).abs() < 1e-6);
        assert!((c.offset_depth(50.0, -50.0) - 0.1).abs() < 1e-6);
        assert!((c.offset_depth(25.0, -75.0) - (-0.05)).abs() < 1e-6);
        // Outside: clamped to the nearest edge value.
        assert_eq!(c.offset_depth(-50.0, 30.0), c.offset_depth(0.0, 0.0));
        assert_eq!(c.offset_depth(200.0, -200.0), c.offset_depth(100.0, -100.0));
    }

    #[test]
    fn probe_points_normalize_the_origin_and_sort_axes() {
        // Same grid but points supplied in a shuffled order with a constant +0.7 bias.
        let base = grid();
        let mut pts = Vec::new();
        for (r, &y) in base.ys.iter().enumerate().rev() {
            for (c, &x) in base.xs.iter().enumerate().rev() {
                pts.push((x, y, base.depths[r][c] + 0.7));
            }
        }
        let (cal, r0) = DepthCalibration::from_probe("测试机", AxisMap::default(), &pts).unwrap();
        assert!((r0 - 0.7).abs() < 1e-6, "{r0}");
        assert_eq!(cal.xs, base.xs);
        assert_eq!(cal.ys, base.ys);
        for (got, want) in cal.depths.iter().flatten().zip(base.depths.iter().flatten()) {
            assert!((got - want).abs() < 1e-6);
        }
    }

    #[test]
    fn file_round_trip_and_invalid_data() {
        let c = grid();
        let p = std::env::temp_dir().join(format!("penkaku-depth-{}.toml", std::process::id()));
        c.save(&p).unwrap();
        let back = DepthCalibration::load(&p).unwrap();
        assert_eq!(back, c);
        std::fs::remove_file(&p).ok();
        // Missing a node / non-rectangular points is rejected.
        let pts = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.1), (0.0, -10.0, 0.2)];
        assert!(DepthCalibration::from_probe("x", AxisMap::default(), &pts).is_err());
        let mut bad = c.clone();
        bad.depths[0][0] = f32::NAN;
        assert!(bad.validate().is_err());
        let mut inv = c;
        inv.axis_map = AxisMap { invert_x: true, ..Default::default() };
        assert!(!inv.applies_to(DeviceType::StepperPenUp, AxisMap::default()));
        assert!(inv.applies_to(DeviceType::StepperPenUp, inv.axis_map));
    }
}
