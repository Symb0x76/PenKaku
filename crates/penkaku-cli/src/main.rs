mod fake_grbl;
mod marks;

use std::path::{Path, PathBuf};
use std::time::Duration;

use penkaku_core::font::library::{FontKey, FontLibrary};
use penkaku_core::font::{Font, svg};
use penkaku_core::{Error, Result, calibration, config, handwriting, layout};
use penkaku_output as gcode;
use penkaku_device::{discovery, esp3d, grbl, transport};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "PenKaku: fonts, layout and device control for pen-plotter handwriting machines")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

// Parsed once per process; boxing `Write`'s many flags would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Cmd {
    /// List serial ports
    Ports,
    /// Find wireless boards on the LAN
    Discover,
    /// Send one command over serial (or telnet with --ip) and print replies
    Send {
        command: String,
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        ip: Option<String>,
        #[arg(long, default_value_t = transport::DEFAULT_BAUD)]
        baud: u32,
    },
    /// Stream a G-code file (serial, or telnet with --ip)
    Stream {
        file: PathBuf,
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        ip: Option<String>,
        #[arg(long, default_value_t = transport::DEFAULT_BAUD)]
        baud: u32,
    },
    /// SD card over HTTP
    Sd {
        ip: String,
        #[command(subcommand)]
        op: SdOp,
    },
    /// Show local font folders and list each SVG font's ID, name, character count and file
    Fonts {
        /// Filter by part of the font name
        #[arg(long, default_value = "")]
        search: String,
        /// Print the characters in one local font, sorted by Unicode code point
        #[arg(long, value_name = "ID", allow_negative_numbers = true, conflicts_with = "search")]
        chars: Option<i64>,
    },
    /// Generate writing G-code from text; print to stdout or --out, optionally stream
    Write {
        text: String,
        #[command(flatten)]
        font: FontInput,
        #[arg(long)]
        out: Option<PathBuf>,
        /// mm per glyph unit (character size). Prefer --font-size, which uses the calibrated rule.
        #[arg(long, default_value_t = 1.0)]
        scale: f32,
        /// ChiXie3 font size; sets mm per unit = size / 100 (verified by capture). Overrides --scale.
        #[arg(long)]
        font_size: Option<f32>,
        /// Handwriting/deformation profile (TOML). Write a template with `penkaku-cli style-template`.
        #[arg(long)]
        style: Option<PathBuf>,
        /// Override the style's random seed (same seed = same page)
        #[arg(long)]
        seed: Option<u64>,
        /// Force handwriting jitter off, even if the style enables it
        #[arg(long)]
        no_jitter: bool,
        /// Force base character deformation on (style ranges, or ChiXie3 defaults)
        #[arg(long)]
        deform: bool,
        /// Page origin in mm (machine coords). Y is the top; glyphs descend from it.
        #[arg(long, default_value_t = 0.0)]
        origin_x: f32,
        #[arg(long, default_value_t = 24.0)]
        origin_y: f32,
        /// Prepend `G92 X0 Y0` to zero work coords at the pen's current position.
        #[arg(long)]
        zero: bool,
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        ip: Option<String>,
        /// Print a JSON report on stdout: pages, missing_chars, overflow_lines, out_path. Needs
        /// --out, --dry-run or a device (the G-code can't share stdout)
        #[arg(long)]
        json: bool,
        /// Lay out and check only: no G-code file, nothing streamed
        #[arg(long, conflicts_with_all = ["out", "port", "ip"])]
        dry_run: bool,
        /// Paragraph / character formats by paragraph number or matched text (.json or .toml;
        /// see crates/penkaku-cli/src/marks.rs). Alignment needs a page, so it only shows in `pdf`
        #[arg(long)]
        marks: Option<PathBuf>,
        /// 落笔深度校准网格文件 (depth_calibration.toml); Z follows the machine grid
        #[arg(long)]
        depth_calibration: Option<PathBuf>,
    },
    /// Lay text out on a ruled A4 page and write it as PDF (导出 PDF)
    Pdf {
        text: String,
        #[command(flatten)]
        font: FontInput,
        #[arg(long)]
        out: PathBuf,
        /// ChiXie3 font size
        #[arg(long, default_value_t = 100.0)]
        font_size: f32,
        /// Ruled rows per page (the 打印背景图 ruling)
        #[arg(long, default_value_t = 24)]
        rows: u32,
        /// Leave the handwriting out (打印背景图 only)
        #[arg(long)]
        no_ink: bool,
        /// Leave the ruling out (打印文字 only)
        #[arg(long)]
        no_background: bool,
        /// Print a JSON report on stdout: pages, missing_chars, overflow_lines, out_path
        #[arg(long)]
        json: bool,
        /// Paragraph / character formats by paragraph number or matched text (.json or .toml;
        /// see crates/penkaku-cli/src/marks.rs)
        #[arg(long)]
        marks: Option<PathBuf>,
    },
    /// 字体几何标签: shape measures of SVG or glyph JSON fonts (aspect, slant, fill, ink, joined)
    FontTags {
        #[arg(required = true)]
        fonts: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Write the same text in several SVG or glyph JSON fonts, one band each on an A4 PDF, to compare
    CompareFonts {
        text: String,
        /// Two or more SVG or glyph JSON fonts, top to bottom (repeat the flag)
        #[arg(long = "font", visible_alias = "font-json", required = true)]
        fonts: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 100.0)]
        font_size: f32,
    },
    /// Fit mm-per-glyph-unit from G-code captured from ChiXie3 (see docs/protocol.md)
    Calibrate {
        /// Captured G-code (one line per command, as ChiXie3 streamed it)
        capture: PathBuf,
        /// The exact text ChiXie3 wrote (whitespace is ignored)
        #[arg(long)]
        text: String,
        #[command(flatten)]
        font: FontInput,
        /// Z value that means pen down in the capture
        #[arg(long, default_value_t = 2.0)]
        pen_down_z: f32,
    },
    /// Print a style profile (ChiXie3 defaults, jitter on, deformation off) for `write --style`
    StyleTemplate,
    /// Convert ChiXie3's config.ini writing/deformation settings into a style profile
    /// (only [WriteConfig] and [CharacterDeformation] are read)
    ImportStyle {
        /// Default: %USERPROFILE%\ChiXie3\conf\config.ini
        #[arg(long)]
        from: Option<PathBuf>,
    },
    /// Pretend to be a Grbl board on TCP and record every line streamed to it (captures ChiXie3's
    /// output without hardware; see tools/capture/README.md)
    FakeGrbl {
        /// Where the recorded G-code goes
        out: PathBuf,
        #[arg(long, default_value = "127.0.0.1:23")]
        bind: String,
        /// Stop after this line (ChiXie3 ends every job with it)
        #[arg(long, default_value = "G90G0 X0Y0")]
        end: String,
        /// Give up after this many seconds without traffic
        #[arg(long, default_value_t = 120)]
        idle: u64,
        /// Delay before each `ok` (ChiXie3 stalls when acks arrive back to back)
        #[arg(long, default_value_t = 5)]
        ack_delay_ms: u64,
    },
    /// Detect table frames in a PDF or an image (PNG / JPEG) and print each table: position, column
    /// widths, row heights and cell spans. `--json` prints the cell spans in the format of
    /// crates/penkaku-import/tests/forms-real/<name>.cells.json
    DetectTable {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Compare two G-code captures stroke by stroke: count, points per stroke and shape. Exit 1 if
    /// they differ more than --tol (absolute positions are not compared: spacing is random)
    CaptureDiff {
        a: PathBuf,
        b: PathBuf,
        /// Max per-point deviation in mm after aligning each stroke on its first point
        #[arg(long, default_value_t = 0.05)]
        tol: f32,
        #[arg(long, default_value_t = 2.0)]
        pen_down_z: f32,
    },
}

struct CaptureDiff {
    point_mismatches: usize,
    max_dev: f32,
}

/// Compare strokes pairwise in order. Each stroke is aligned on its first point, so random
/// character spacing and line offsets don't count; glyph shape and stroke structure do.
fn capture_diff(a: &[Vec<(f32, f32)>], b: &[Vec<(f32, f32)>]) -> CaptureDiff {
    let mut d = CaptureDiff { point_mismatches: 0, max_dev: 0.0 };
    for (sa, sb) in a.iter().zip(b) {
        if sa.len() != sb.len() {
            d.point_mismatches += 1;
            continue;
        }
        let (oa, ob) = (sa[0], sb[0]);
        for (pa, pb) in sa.iter().zip(sb) {
            let dev = ((pa.0 - oa.0) - (pb.0 - ob.0)).hypot((pa.1 - oa.1) - (pb.1 - ob.1));
            d.max_dev = d.max_dev.max(dev);
        }
    }
    d
}

/// Lay `text` out, with `--marks` formats when given.
fn lay(text: &str, font: &penkaku_core::font::Font, p: &layout::PageParams, marks: Option<&std::path::Path>) -> penkaku_core::Result<layout::Document> {
    let Some(path) = marks else { return Ok(layout::layout(text, font, p)) };
    let rules = marks::load(path).map_err(penkaku_core::Error::Config)?;
    let chars: Vec<char> = text.chars().collect();
    let ids: Vec<u64> = (0..chars.len() as u64).collect();
    let (paras, styles) = marks::apply(&rules, &chars, p.mm_per_unit * layout::EM_UNITS);
    Ok(layout::layout_flow(&layout::Flow { chars: &chars, ids: &ids, paras: &paras, styles: &styles, ..Default::default() }, font, p))
}

/// `compare-fonts`: `text` in each font, one horizontal band per font down the writable area,
/// dashed rules between bands. Also says, per font, whether the text was cut to fit its band.
fn compare_sheet(text: &str, fonts: &[penkaku_core::font::Font], settings: &penkaku_core::config::Settings) -> (layout::Document, Vec<bool>) {
    let (w, h) = settings.page.writable();
    let band = h / fonts.len().max(1) as f32;
    let mut sheet = layout::Document::default();
    let mut page = layout::Page::default();
    let mut cut = Vec::new();
    for (k, font) in fonts.iter().enumerate() {
        let top = -(k as f32) * band;
        let p = layout::PageParams { origin: (0.0, top), page: Some(layout::PageBox { width: w, height: band }), ..settings.page_params_with(layout::Ruling::Free) };
        let doc = layout::layout(text, font, &p);
        cut.push(doc.pages.len() > 1);
        if let Some(first) = doc.pages.into_iter().next() {
            page.stroke_chars.extend(std::iter::repeat_n(0, first.strokes.len()));
            page.strokes.extend(first.strokes);
        }
        if k > 0 {
            page.guides.push(layout::Guide { a: (0.0, top), b: (w, top), dashed: true });
        }
    }
    sheet.pages.push(page);
    (sheet, cut)
}

/// `write --json` / `pdf --json`: what a script or agent needs to decide whether to change the
/// font, the size or the text. Lines are 0-based; pages 1-based.
fn report(doc: &layout::Document, text: &str, out: Option<&std::path::Path>) -> serde_json::Value {
    let chars: Vec<char> = text.chars().collect();
    let overflow: Vec<serde_json::Value> = layout::inspect::overflow_lines(doc, chars.len())
        .into_iter()
        .map(|i| {
            let l = doc.lines[i];
            let line: String = chars[l.start.min(chars.len())..l.end.min(chars.len())].iter().collect();
            serde_json::json!({ "line": i, "page": l.page + 1, "text": line })
        })
        .collect();
    serde_json::json!({
        "pages": doc.pages.len(),
        "missing_chars": doc.missing.iter().map(char::to_string).collect::<Vec<_>>(),
        "overflow_lines": overflow,
        "out_path": out.map(|p| p.display().to_string()),
    })
}

/// The `write` program. `zero`: work coords start at the pen's current position (`G92 X0 Y0`).
/// Otherwise the board's remembered origin (an earlier 设为原点) holds: the body's leading pen-up
/// is followed by a rapid to it, so writing never starts from wherever the pen was jogged to.
fn job_gcode(body: String, zero: bool) -> String {
    if zero {
        return format!("G92 X0 Y0\n{body}");
    }
    let (pen_up, rest) = body.split_once('\n').unwrap_or((&body, ""));
    format!("{pen_up}\n{}\n{rest}", penkaku_core::profile::PARK)
}

#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct FontInput {
    /// Local ID from `penkaku-cli fonts`
    #[arg(long, allow_negative_numbers = true)]
    font_id: Option<i64>,
    /// Path to an SVG font or a glyph JSON file
    #[arg(long, visible_alias = "font-json", value_name = "FILE")]
    font: Option<PathBuf>,
}

impl FontInput {
    fn load(&self) -> Result<Font> {
        match (&self.font, self.font_id) {
            (Some(path), _) => read_font(path),
            (_, Some(id)) => load_local_font(&font_library()?, id),
            _ => unreachable!("clap requires a font file or ID"),
        }
    }
}

fn read_font(path: &Path) -> Result<Font> {
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("svg")) {
        Ok(svg::read_file(path)?.0)
    } else {
        Font::from_json(&std::fs::read(path)?)
    }
}

fn font_library() -> Result<FontLibrary> {
    Ok(config::Settings::load(&config::Settings::default_path()?)?.fonts.library())
}

fn load_local_font(library: &FontLibrary, id: i64) -> Result<Font> {
    let entry = library.find(&FontKey::from_local_id(id)).ok_or_else(|| {
        Error::Font(format!("local font {id} not found. Run `penkaku-cli fonts` to see the folders and available IDs."))
    })?;
    Ok(entry.load()?.0)
}

fn font_chars(font: &Font) -> String {
    let mut chars: Vec<_> = font.glyphs.keys().copied().collect();
    chars.sort_unstable();
    let mut text = String::new();
    for ch in chars {
        if ch.is_control() {
            text.extend(ch.escape_debug());
        } else {
            text.push(ch);
        }
    }
    text
}

fn list_fonts(library: &FontLibrary, search: &str) {
    println!("Place single-line .svg fonts in {}", library.default_dir.display());
    for dir in &library.extra_dirs {
        println!("Also scanning {}", dir.display());
    }
    let search = search.to_lowercase();
    println!("ID\tName\tReported characters\tFile");
    for entry in library.scan() {
        let name = entry.display_name();
        if search.is_empty() || name.to_lowercase().contains(&search) {
            println!("{}\t{}\t{}\t{}", entry.key.local_id(), name, entry.chars, entry.path.display());
        }
    }
}

#[derive(Subcommand)]
enum SdOp {
    Ls { #[arg(default_value = esp3d::TASK_DIR)] dir: String },
    Upload { file: PathBuf, #[arg(long, default_value = esp3d::TASK_DIR)] dir: String },
    Rm { name: String, #[arg(long, default_value = esp3d::TASK_DIR)] dir: String },
    Run { path: String },
    Status,
}

fn print_progress(e: grbl::StreamEvent) {
    match e {
        grbl::StreamEvent::Progress { done, total } => eprint!("\r{done}/{total}"),
        grbl::StreamEvent::Status(_) => {}
        grbl::StreamEvent::Message(m) => eprint!("\n{m}\n"),
        grbl::StreamEvent::Resynced { lost } => eprint!("\nresynced: {lost} lost ack(s)\n"),
    }
}

fn open(port: Option<String>, ip: Option<String>, baud: u32) -> penkaku_core::Result<Box<dyn transport::Link>> {
    Ok(match (ip, port) {
        (Some(ip), _) => Box::new(transport::open_telnet(&ip, transport::DEFAULT_TELNET_PORT)?),
        (None, Some(p)) => Box::new(transport::open_serial(&p, baud)?),
        (None, None) => {
            let p = transport::list_ports()?
                .into_iter()
                .find(|p| p.known_device)
                .ok_or_else(|| std::io::Error::other("no ChiXie serial port found; pass --port"))?;
            Box::new(transport::open_serial(&p.name, baud)?)
        }
    })
}

fn main() -> penkaku_core::Result<()> {
    env_logger::init();
    match Cli::parse().cmd {
        Cmd::Ports => {
            for p in transport::list_ports()? {
                println!("{}\t{}{}", p.name, p.description, if p.known_device { "\t[chixie]" } else { "" });
            }
        }
        Cmd::Discover => {
            for d in discovery::discover()? {
                println!("{}\t{}\t{}", d.ip, d.friendly_name.unwrap_or_default(), d.model_name.unwrap_or_default());
            }
        }
        Cmd::Send { command, port, ip, baud } => {
            let mut link = open(port, ip, baud)?;
            for l in grbl::command(link.as_mut(), &command, Duration::from_secs(10))? {
                println!("{l}");
            }
            println!("ok");
        }
        Cmd::Stream { file, port, ip, baud } => {
            let text = std::fs::read_to_string(file)?;
            let mut link = open(port, ip, baud)?;
            grbl::stream(link.as_mut(), text.lines(), &grbl::Control::default(), print_progress)?;
            eprintln!("\ndone");
        }
        Cmd::Sd { ip, op } => {
            let b = esp3d::Board::new(&ip)?;
            let out = match op {
                SdOp::Ls { dir } => b.list(&dir)?,
                SdOp::Upload { file, dir } => b.upload_file(&dir, &file)?,
                SdOp::Rm { name, dir } => b.delete(&dir, &name)?,
                SdOp::Run { path } => b.run_sd_file(&path)?,
                SdOp::Status => b.status()?,
            };
            println!("{out}");
        }
        Cmd::Fonts { search, chars } => {
            let library = font_library()?;
            match chars {
                Some(id) => println!("{}", font_chars(&load_local_font(&library, id)?)),
                None => list_fonts(&library, &search),
            }
        }
        Cmd::ImportStyle { from } => {
            let path = match from {
                Some(p) => p,
                None => PathBuf::from(std::env::var("USERPROFILE").map_err(|_| {
                    penkaku_core::Error::Config("USERPROFILE not set; pass --from".into())
                })?)
                .join(r"ChiXie3\conf\config.ini"),
            };
            print!("{}", config::import_chixie3(&std::fs::read_to_string(&path)?).to_toml());
        }
        Cmd::FakeGrbl { out, bind, end, idle, ack_delay_ms } => {
            let listener = std::net::TcpListener::bind(&bind)?;
            eprintln!("fake-grbl: listening on {bind}, recording to {}", out.display());
            let (why, lines) = fake_grbl::run(&listener, &out, &end, Duration::from_secs(idle), Duration::from_millis(ack_delay_ms))?;
            eprintln!("fake-grbl: {lines} lines, stopped: {why:?}");
            if why != fake_grbl::End::Marker {
                std::process::exit(2);
            }
        }
        Cmd::DetectTable { file, json } => {
            let pages = penkaku_import::detect(&std::fs::read(&file)?).map_err(|e| penkaku_core::Error::Config(format!("{}: {e}", file.display())))?;
            if json {
                let tables: Vec<String> = pages
                    .iter()
                    .flat_map(|p| &p.tables)
                    .map(|t| format!("[{}]", t.cells.iter().map(|c| format!("[{}, {}, {}, {}]", c.0, c.1, c.2, c.3)).collect::<Vec<_>>().join(", ")))
                    .collect();
                println!("[{}]", tables.join(",\n "));
                return Ok(());
            }
            let f = |v: &[f32]| v.iter().map(|x| format!("{x:.1}")).collect::<Vec<_>>().join(" ");
            for (k, p) in pages.iter().enumerate() {
                let unit = match p.mm_per_unit {
                    Some(m) if (m - 1.0).abs() < 1e-6 => "mm".to_string(),
                    Some(m) => format!("px ({m:.4} mm/px)"),
                    None => "px (scale unknown)".to_string(),
                };
                println!("page {}: {} table(s), units {unit}", k + 1, p.tables.len());
                for (i, t) in p.tables.iter().enumerate() {
                    println!("  table {}: at ({:.1}, {:.1}), {} cells", i + 1, t.x, t.y, t.cells.len());
                    println!("    cols {}", f(&t.cols));
                    println!("    rows {}", f(&t.rows));
                    let merged: Vec<String> = t.cells.iter().filter(|c| c.2 - c.0 > 1 || c.3 - c.1 > 1).map(|c| format!("r{}-{} c{}-{}", c.0, c.2 - 1, c.1, c.3 - 1)).collect();
                    if !merged.is_empty() {
                        println!("    merged {}", merged.join(", "));
                    }
                }
            }
            if let Some(msg) = penkaku_import::failed_pages_message(&pages) {
                eprintln!("{msg}");
            }
        }
        Cmd::FontTags { fonts, json } => {
            let mut rows = Vec::new();
            for path in &fonts {
                let tags = read_font(path)?.geometry_tags();
                rows.push(serde_json::json!({ "font": path.display().to_string(), "tags": tags }));
                if !json {
                    match tags {
                        Some(t) => println!(
                            "{}\taspect {:.2}\tslant {:+.1}°\tfill {:.2}\tink {:.1} em\tjoined {:.0}%\t({} glyphs)",
                            path.display(),
                            t.aspect,
                            t.slant_deg,
                            t.fill,
                            t.ink_em,
                            t.joined * 100.0,
                            t.sampled
                        ),
                        None => println!("{}\tno ink", path.display()),
                    }
                }
            }
            if json {
                println!("{}", serde_json::Value::Array(rows));
            }
        }
        Cmd::CompareFonts { text, fonts, out, font_size } => {
            let loaded = fonts.iter().map(|p| Ok(read_font(p)?.with_composed_symbols())).collect::<penkaku_core::Result<Vec<_>>>()?;
            let mut settings = penkaku_core::config::Settings::default();
            settings.page.font_size = font_size;
            let (doc, cut) = compare_sheet(&text, &loaded, &settings);
            let o = gcode::pdf::PdfOptions { paper: settings.page.paper, margins: settings.page.margins, ..Default::default() };
            std::fs::write(&out, gcode::pdf::pdf(&doc, &o))?;
            for (k, (path, cut)) in fonts.iter().zip(cut).enumerate() {
                eprintln!("band {}: {}{}", k + 1, path.display(), if cut { " (text cut to fit its band)" } else { "" });
            }
            eprintln!("→ {}", out.display());
        }
        Cmd::CaptureDiff { a, b, tol, pen_down_z } => {
            let sa = calibration::parse_strokes(&std::fs::read_to_string(&a)?, pen_down_z);
            let sb = calibration::parse_strokes(&std::fs::read_to_string(&b)?, pen_down_z);
            let d = capture_diff(&sa, &sb);
            println!("strokes\t{}\t{}", sa.len(), sb.len());
            println!("point_count_mismatches\t{}", d.point_mismatches);
            println!("max_shape_dev_mm\t{:.4}", d.max_dev);
            if sa.len() != sb.len() || d.point_mismatches > 0 || d.max_dev > tol {
                std::process::exit(1);
            }
        }
        Cmd::StyleTemplate => {
            let mut s = handwriting::StyleFile::default();
            s.handwriting.enabled = true;
            s.handwriting.seed = 1;
            print!("{}", s.to_toml());
        }
        Cmd::Calibrate { capture, text, font, pen_down_z } => {
            let strokes = calibration::parse_strokes(&std::fs::read_to_string(capture)?, pen_down_z);
            let font = font.load()?;
            let f = calibration::fit(&strokes, &text, &font)?;
            println!("mm_per_unit\t{:.5}", f.mm_per_unit);
            println!("rms_mm\t{:.4}", f.rms);
            for (ch, si, cap, fnt) in &f.skipped {
                println!("skipped\t'{ch}' stroke {si}: capture {cap} points, font {fnt}");
            }
            println!("glyph\toffset_x\toffset_y\tadvance_to_next\trms");
            for (i, p) in f.placements.iter().enumerate() {
                let adv = f.placements.get(i + 1).map(|n| format!("{:.3}", n.offset.0 - p.offset.0)).unwrap_or_default();
                println!("{}\t{:.3}\t{:.3}\t{adv}\t{:.4}", p.ch, p.offset.0, p.offset.1, p.rms);
            }
        }
        Cmd::Pdf { text, font, out, font_size, rows, no_ink, no_background, json, marks } => {
            let font = font.load()?.with_composed_symbols();
            let mut settings = penkaku_core::config::Settings::default();
            settings.page.font_size = font_size;
            let ruling = layout::Ruling::Rows { rows: (rows, rows), columns: 1, column_gap: 0.0, widths: vec![], band: None, upper: false, dashed: false, divider: false };
            let doc = lay(&text, &font, &settings.page_params_with(ruling), marks.as_deref())?;
            let o = gcode::pdf::PdfOptions { ink: !no_ink, background: !no_background, paper: settings.page.paper, margins: settings.page.margins, ..Default::default() };
            std::fs::write(&out, gcode::pdf::pdf(&doc, &o))?;
            eprintln!("{} page(s), {} strokes → {}", doc.pages.len(), doc.stroke_count(), out.display());
            if json {
                println!("{}", report(&doc, &text, Some(&out)));
            }
        }
        Cmd::Write {
            text, font, out, scale, font_size, style, seed, no_jitter, deform, origin_x, origin_y, zero, port, ip, json, dry_run, marks, depth_calibration,
        } => {
            if json && !dry_run && out.is_none() && port.is_none() && ip.is_none() {
                return Err(penkaku_core::Error::Config("--json needs --out, --dry-run or a device: the G-code would share stdout".into()));
            }
            let font = font.load()?.with_composed_symbols();
            eprintln!("font: {} glyphs", font.glyphs.len());
            let file = style.as_deref().map(handwriting::StyleFile::load).transpose()?;
            let resolved = handwriting::resolve(file, seed, no_jitter, deform);
            let params = layout::PageParams {
                mm_per_unit: font_size.map(calibration::mm_per_unit_for_font_size).unwrap_or(scale),
                origin: (origin_x, origin_y),
                style: resolved.handwriting,
                deformation: resolved.deformation,
                ..Default::default()
            };
            let doc = lay(&text, &font, &params, marks.as_deref())?;
            if !doc.missing.is_empty() {
                eprintln!("missing glyphs (skipped): {}", doc.missing.iter().collect::<String>());
            }
            if dry_run {
                if json {
                    println!("{}", report(&doc, &text, None));
                } else {
                    eprintln!("{} page(s), {} strokes", doc.pages.len(), doc.stroke_count());
                }
                return Ok(());
            }
            let mut profile = penkaku_core::profile::DeviceProfile::default();
            if let Some(path) = &depth_calibration {
                let cal = penkaku_core::depth::DepthCalibration::load(path)?;
                if !cal.applies_to(profile.device_type, profile.axis_map) {
                    return Err(penkaku_core::Error::Config(format!("{} 与当前设备类型或轴映射不匹配", path.display())));
                }
                profile.depth_calibration = Some(Box::new(cal));
            }
            let gcode = job_gcode(gcode::emit_document(&doc, &profile), zero);
            match &out {
                Some(path) => std::fs::write(path, &gcode)?,
                None if port.is_none() && ip.is_none() => print!("{gcode}"),
                None => {}
            }
            if port.is_some() || ip.is_some() {
                let mut link = open(port, ip, transport::DEFAULT_BAUD)?;
                grbl::stream(link.as_mut(), gcode.lines(), &grbl::Control::default(), print_progress)?;
                eprintln!("\ndone");
            }
            if json {
                println!("{}", report(&doc, &text, out.as_deref()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_font_options_accept_signed_ids_and_a_single_source() {
        let Cmd::Write { font, .. } = Cli::try_parse_from(["cli", "write", "A", "--font-id", "-123"]).unwrap().cmd else { panic!() };
        assert_eq!(font.font_id, Some(-123));
        let Cmd::Fonts { chars, .. } = Cli::try_parse_from(["cli", "fonts", "--chars", "-123"]).unwrap().cmd else { panic!() };
        assert_eq!(chars, Some(-123));
        assert!(Cli::try_parse_from(["cli", "write", "A", "--font", "my.svg", "--font-id", "123"]).is_err());
        assert!(Cli::try_parse_from(["cli", "write", "A"]).is_err());
    }

    #[test]
    fn json_font_alias_keeps_the_original_character_set() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../penkaku-core/tests/fixtures/font_fixture.json");
        let Cmd::Write { font, .. } = Cli::try_parse_from(["cli", "write", "A", "--font-json", path]).unwrap().cmd else { panic!() };
        assert_eq!(font_chars(&font.load().unwrap()), ".A你好");
    }

    #[test]
    fn local_svg_has_the_same_characters_by_id_and_by_path() {
        let dir = std::env::temp_dir().join(format!("penkaku-cli-font-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("sample.svg");
        let svg = r#"<svg><font><glyph unicode="汉" d="M0 1 L1 2"/><glyph unicode="A" d="M2 1 L1 3"/></font></svg>"#;
        std::fs::write(&path, svg).unwrap();
        let library = FontLibrary::new(dir.clone(), vec![]);
        let id = library.scan()[0].key.local_id();
        assert!(id < 0);
        assert_eq!(font_chars(&read_font(&path).unwrap()), "A汉");
        assert_eq!(font_chars(&load_local_font(&library, id).unwrap()), "A汉");
        assert!(load_local_font(&library, 1).is_err());
        std::fs::write(&path, r#"<svg><font><glyph unicode="AB" d="M0 1 L1 2"/></font></svg>"#).unwrap();
        assert!(read_font(&path).is_err());
        assert!(load_local_font(&library, library.scan()[0].key.local_id()).is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn write_travels_to_the_remembered_origin_unless_zeroing_here() {
        let body = "G1G90 Z0 F8000\nG0 X10.000 Y50.000\n".to_string();
        assert_eq!(job_gcode(body.clone(), false), "G1G90 Z0 F8000\nG90G0 X0Y0\nG0 X10.000 Y50.000\n");
        assert_eq!(job_gcode(body, true), "G92 X0 Y0\nG1G90 Z0 F8000\nG0 X10.000 Y50.000\n");
    }

    #[test]
    fn compare_sheet_stacks_one_band_per_font() {
        let font = penkaku_core::font::Font::from_json(include_bytes!("../../penkaku-core/tests/fixtures/font_fixture.json")).unwrap();
        let settings = penkaku_core::config::Settings::default();
        let (one, _) = compare_sheet("你好", std::slice::from_ref(&font), &settings);
        let (doc, cut) = compare_sheet("你好", &[font.clone(), font.clone(), font], &settings);
        let (n, page) = (one.pages[0].strokes.len(), &doc.pages[0]);
        assert_eq!((doc.pages.len(), page.strokes.len(), page.stroke_chars.len(), page.guides.len(), cut), (1, 3 * n, 3 * n, 2, vec![false; 3]));
        // Each copy sits one band lower than the one before.
        let band = settings.page.writable().1 / 3.0;
        let dy = page.strokes[0][0].1 - page.strokes[n][0].1;
        assert!((dy - band).abs() < 1e-3, "{dy} vs {band}");
    }

    #[test]
    fn json_report_lists_missing_chars_and_overflow() {
        let font = penkaku_core::font::Font::from_json(include_bytes!("../../penkaku-core/tests/fixtures/font_fixture.json")).unwrap();
        let p = layout::PageParams { page: Some(layout::PageBox { width: 3.0, height: 100.0 }), ..Default::default() };
        let doc = layout::layout("你\u{2603}", &font, &p);
        let r = report(&doc, "你\u{2603}", Some(std::path::Path::new("a.pdf")));
        assert_eq!(r["pages"], 1);
        assert_eq!(r["missing_chars"], serde_json::json!(["\u{2603}"]));
        assert_eq!(r["overflow_lines"][0]["text"], "你\u{2603}");
        assert_eq!(r["out_path"], "a.pdf");
        let r = report(&layout::layout("你", &font, &layout::PageParams::default()), "你", None);
        assert_eq!((r["overflow_lines"].as_array().unwrap().len(), &r["out_path"]), (0, &serde_json::Value::Null));
    }

    #[test]
    fn capture_diff_ignores_offsets_but_not_shape() {
        let a = vec![vec![(0.0, 0.0), (1.0, 0.0)], vec![(5.0, 5.0), (5.0, 6.0)]];
        let shifted = vec![vec![(2.0, 1.0), (3.0, 1.0)], vec![(9.0, 9.0), (9.0, 10.0)]];
        let d = capture_diff(&a, &shifted);
        assert_eq!((d.point_mismatches, d.max_dev), (0, 0.0));
        let bent = vec![vec![(0.0, 0.0), (1.0, 0.5)], vec![(5.0, 5.0)]];
        let d = capture_diff(&a, &bent);
        assert_eq!(d.point_mismatches, 1);
        assert!((d.max_dev - 0.5).abs() < 1e-6);
    }
}
