//! Output pipeline (plan §2.3): laid-out pages → ordered, transformed strokes → G-code with a
//! resume map. Settings live in `penkaku_core::{profile, config}`; this crate only computes.

pub mod emit;
pub mod pdf;
pub mod picture_sheet;
pub mod plan;

pub use emit::{
    DEPTH_PROBE_GAP_MM, DEPTH_PROBE_LINE_MM, LADDER_GAP_MM, PageCode, ProbeStation, depth_ladder, depth_probe, depth_verify, emit, emit_document, emit_mapped,
    emit_written, probe_stations, standalone,
};
pub use plan::{OutputOptions, Sheet, Written, plan, plan_all, write};
