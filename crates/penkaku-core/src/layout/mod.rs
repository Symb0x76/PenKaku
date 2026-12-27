//! Text → positioned pen strokes in machine mm (`Document`).
//!
//! The preview and the G-code emitter (`penkaku-output`) both consume the same `Document`, so what is
//! shown is what is drawn. Glyph units are scaled to mm and Y is flipped (glyph y-down → machine
//! y-up). The page origin is the top-left corner, in machine mm.
//!
//! With every effect off, the arithmetic here keeps the exact float expressions and operation
//! order of the original `writing::text_to_gcode`, so its output stays byte-identical. The golden
//! test and the `legacy_oracle` test (both in `penkaku-output`) check this; don't reorder the math.

use crate::deformation::Deformation;
use crate::font::Glyph;
use crate::font::fontset::Glyphs;
#[cfg(test)]
use crate::font::Font;
use crate::handwriting::{HandwritingStyle, Jitter, SALT_DEFORM, is_cjk, rng_for};

mod block;
#[cfg(test)]
mod block_tests;
pub use block::{TableCellFix, adjust_table_cells};
pub mod inspect;
pub mod kinsoku;
mod pen;
mod segment;
#[cfg(test)]
#[cfg(test)]
mod tests;

pub use pen::glyph_for;
mod cache;
pub use cache::DeformCache;
use pen::{Pen, draw_char};

/// One pen-down polyline in machine mm.
pub type Stroke = Vec<(f32, f32)>;

/// Paragraph alignment. Justify stretches wrapped lines only; in a grid, centre and right move
/// by whole cells and justify does nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

/// The ASCII arrow an arrow character replaced (`<--------`, `===>` …), kept so 箭头写成一笔
/// can draw it with the same span as the source characters. Internal layout metadata (stored on
/// the character's `Tuning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ArrowSpan {
    pub left: bool,
    pub right: bool,
    /// Number of shaft characters (`-` or `=`).
    pub shaft: u32,
    /// Shaft character was `=` rather than `-`.
    pub double: bool,
}

/// 字符微调: a per-character nudge, size and shape change. Identity = `Tuning::default()`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Tuning {
    /// Move right (mm).
    pub dx_mm: f32,
    /// Move down (mm); 上移 is negative.
    pub dy_mm: f32,
    /// Size factor (A+ / A−), about the glyph's bottom-left.
    pub scale: f32,
    /// Width factor (变胖 / 变瘦).
    pub width: f32,
    /// 变形: each bump draws a new deformation for this character.
    pub reroll: u32,
    /// Source ASCII arrow (only on an arrow converted by 箭头写成一笔).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrow: Option<ArrowSpan>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self { dx_mm: 0.0, dy_mm: 0.0, scale: 1.0, width: 1.0, reroll: 0, arrow: None }
    }
}

impl Tuning {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

/// 上标 / 下标.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Script {
    #[default]
    None,
    Super,
    Sub,
}

/// 字符格式 as layout sees it. Identity = `CharStyle::default()`.
///
/// The factors below are ours, not measured from ChiXie3 yet (VERIFY against a capture).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharStyle {
    /// Size relative to the document's (the char's 字号 ÷ the page's).
    pub scale: f32,
    /// −1 左倾斜, 0 upright, +1 右倾斜.
    pub tilt: i8,
    pub underline: bool,
    pub strike: bool,
    pub script: Script,
    /// 标题: larger.
    pub title: bool,
}

impl Default for CharStyle {
    fn default() -> Self {
        Self { scale: 1.0, tilt: 0, underline: false, strike: false, script: Script::None, title: false }
    }
}

/// Shear of a tilted char (degrees from upright).
pub const TILT_DEG: f32 = 12.0;
/// Super / subscript size factor.
pub const SCRIPT_SCALE: f32 = 0.6;
/// Superscript raise and subscript drop of the foot, in ems of the line.
pub const SUPER_RAISE: f32 = 0.35;
pub const SUB_DROP: f32 = 0.15;
/// 标题 size factor.
pub const TITLE_SCALE: f32 = 1.5;

impl CharStyle {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Overall size factor.
    pub fn factor(&self) -> f32 {
        let mut f = self.scale;
        if self.title {
            f *= TITLE_SCALE;
        }
        if self.script != Script::None {
            f *= SCRIPT_SCALE;
        }
        f
    }

    /// Glyph shear: x moves `shear × height above the foot`.
    fn shear(&self) -> f32 {
        f32::from(self.tilt.signum()) * TILT_DEG.to_radians().tan()
    }
}

/// Paragraph formatting (one per `'\n'`-separated paragraph).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Para {
    pub align: Align,
    /// First-line indent, mm (two cells in a grid); `None` = the handwriting default.
    pub first_indent: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub strokes: Vec<Stroke>,
    /// Template ruling (row lines, cell boxes, column dividers) in machine mm. Shown in the
    /// editor only; never written: templates describe pre-printed paper.
    pub guides: Vec<Guide>,
    /// Character index (into the laid-out text) of each stroke; same length as `strokes` when
    /// produced by `layout_ids`, empty for hand-built pages. The resume map (断点续写) uses it.
    pub stroke_chars: Vec<usize>,
}

impl Page {
    /// First stroke (in writing order) of the first character at or after `i` in text order that
    /// has strokes; `strokes.len()` if none. Strokes may be reordered (弓字型), so this picks the
    /// character first, then its earliest stroke.
    pub fn first_stroke_from(&self, i: usize) -> usize {
        let Some(c) = self.stroke_chars.iter().copied().filter(|&c| c >= i).min() else { return self.strokes.len() };
        self.stroke_chars.iter().position(|&x| x == c).unwrap_or(self.strokes.len())
    }
}

/// One ruling segment (machine mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guide {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub dashed: bool,
}

/// Nominal glyph height in font units (CJK glyphs span about 0..7). Used to sit text on ruled
/// rows and centre it in grid cells; both placements match ChiXie3 captures (docs/protocol.md).
pub const EM_UNITS: f32 = 7.0;

/// How lines are placed on a page.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Ruling {
    /// Lines every `line_height` from the top (no guides).
    #[default]
    Free,
    /// Ruled paper: `rows` lines per page (a random count in the range, drawn per page),
    /// `columns` equal columns `column_gap` apart, filled top to bottom then left to right.
    /// `widths`: per-column widths (mm) when they don't share the width equally (empty = equal).
    /// `band`: dual-line mode, an upper band (mm) above the writing line; text goes below it, or
    /// into it with `upper`.
    Rows { rows: (u32, u32), columns: u32, column_gap: f32, widths: Vec<f32>, band: Option<f32>, upper: bool, dashed: bool, divider: bool },
    /// Composition grid: one character per `cell` (w, h), `gap` (col, row) between cells.
    Grid { rows: u32, cols: u32, cell: (f32, f32), gap: (f32, f32) },
    /// Table form: `pages[k]` lists page k's cells in writing order; the template's pages repeat.
    /// The text's [`CELL_BREAK`]-separated segments fill the cells one by one.
    Table { pages: Vec<Vec<CellBox>> },
}

/// Ends a table cell's text: the next character starts the next cell (Tab in the editor).
pub const CELL_BREAK: char = '\u{1F}';

/// Anchor of an object in the text flow (an inline table or a flowchart); the object itself is
/// the char's [`Block`] (`Flow::blocks`).
pub const OBJECT: char = '\u{FFFC}';
/// Ends an inline table: `OBJECT` cell `CELL_BREAK` cell … `TABLE_END`.
pub const TABLE_END: char = '\u{1E}';

/// The [`TABLE_END`] of the inline table whose [`OBJECT`] is at `anchor`: the next one, unless
/// another object (not a picture in a cell, `is_picture(k)`) comes first (a broken table).
pub fn table_end(chars: &[char], anchor: usize, is_picture: impl Fn(usize) -> bool) -> Option<usize> {
    (anchor + 1..chars.len()).find(|&k| chars[k] == TABLE_END || (chars[k] == OBJECT && !is_picture(k))).filter(|&k| chars[k] == TABLE_END)
}

/// The cells of the inline table whose [`OBJECT`] is at `anchor` and [`TABLE_END`] at `end`:
/// the [`CELL_BREAK`]-separated char ranges between them, row by row.
pub fn table_cells(chars: &[char], anchor: usize, end: usize) -> Vec<std::ops::Range<usize>> {
    let mut cells = Vec::new();
    let mut a = anchor + 1;
    for (k, &c) in chars.iter().enumerate().take(end).skip(anchor + 1) {
        if c == CELL_BREAK {
            cells.push(a..k);
            a = k + 1;
        }
    }
    cells.push(a..end);
    cells
}

/// Whether the pen draws the borders (框线) of the inline table at `anchor`..`end`: `set` when the
/// user chose; otherwise yes for a table of plain text (handwriting draws such tables by hand),
/// no for one holding a picture (`is_picture(k)`) or with a single cell (a layout frame).
pub fn table_borders(chars: &[char], anchor: usize, end: usize, set: Option<bool>, is_picture: impl Fn(usize) -> bool) -> bool {
    set.unwrap_or_else(|| table_cells(chars, anchor, end).len() > 1 && !(anchor + 1..end).any(|k| chars[k] == OBJECT && is_picture(k)))
}

/// An object drawn by the pen inside the text flow, carried by an [`OBJECT`] char.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// Inline table: column widths (mm). The cells are the [`CELL_BREAK`]-separated text up to
    /// the next [`TABLE_END`], filled row by row; rows = cells / columns, rounded up. `borders`:
    /// 框线 on or off as the user set it; `None` follows [`table_borders`]' default.
    Table {
        cols: Vec<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        borders: Option<bool>,
    },
    /// Flowchart from Mermaid source (see [`crate::diagram::mermaid`]).
    Diagram { source: String },
    /// A picture from a Word document: the pen leaves a `w_mm` × `h_mm` space (smaller when the
    /// line or cell is narrower) with 「图`number`」 in its corner; the image itself goes on the
    /// picture sheet, printed at the space's size, to cut out and glue in. `media`: its file name
    /// in the DOCX (`word/media/…`); `data`: its bytes (not stored in the extras JSON).
    Picture {
        w_mm: f32,
        h_mm: f32,
        number: u32,
        media: String,
        #[serde(skip)]
        data: ImageData,
    },
}

/// A picture's bytes, shared (copying a picture's char does not copy them). Prints as its size.
#[derive(Clone, Default)]
pub struct ImageData(pub Option<std::sync::Arc<[u8]>>);

impl ImageData {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Some(bytes.into()))
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        self.0.as_deref()
    }
    /// The image's size in pixels, from its header (PNG, JPEG, GIF, BMP); `None` otherwise.
    pub fn pixel_size(&self) -> Option<(u32, u32)> {
        let b = self.bytes()?;
        let be = |i: usize| b.get(i..i + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
        let le16 = |i: usize| b.get(i..i + 2).map(|s| u32::from(u16::from_le_bytes([s[0], s[1]])));
        let le32 = |i: usize| b.get(i..i + 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]).unsigned_abs());
        let size = match b {
            [0x89, b'P', b'N', b'G', ..] => (be(16)?, be(20)?),
            [0xFF, 0xD8, ..] => jpeg_frame(b).map(|(w, h, _)| (w, h))?,
            [b'G', b'I', b'F', ..] => (le16(6)?, le16(8)?),
            [b'B', b'M', ..] => (le32(18)?, le32(22)?),
            _ => return None,
        };
        (size.0 > 0 && size.1 > 0).then_some(size)
    }
}

/// Width, height and colour components from a JPEG's start-of-frame marker.
pub fn jpeg_frame(b: &[u8]) -> Option<(u32, u32, u8)> {
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let h = u32::from(b[i + 5]) << 8 | u32::from(b[i + 6]);
            let w = u32::from(b[i + 7]) << 8 | u32::from(b[i + 8]);
            return Some((w, h, b[i + 9]));
        }
        let len = (usize::from(b[i + 2]) << 8) | usize::from(b[i + 3]);
        i += 2 + len;
    }
    None
}

impl std::fmt::Debug for ImageData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageData({} bytes)", self.0.as_ref().map_or(0, |b| b.len()))
    }
}

impl PartialEq for ImageData {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

/// The space left for a [`Block::Picture`]: page, rectangle in machine mm (left, top; y up, so the
/// box runs down from `top`) and size, and the anchor char.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureSlot {
    pub number: u32,
    pub char_ix: usize,
    pub page: usize,
    pub x: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
}

/// Vertical placement of a cell's lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VAlign {
    #[default]
    Top,
    Middle,
    Bottom,
}

/// What a cell does with text that needs more rows than it has (ChiXie3 内容溢出 方案1/2/3).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Overflow {
    /// 方案1 缩放字符: shrink the characters until the text fits, down to `min` × their size.
    Shrink { min: f32 },
    /// 方案2 增加行数: up to `max` rows; the characters shrink with the rows.
    AddRows { max: u32 },
    /// 方案3 忽略溢出内容: what does not fit is not written.
    Clip,
}

impl Default for Overflow {
    fn default() -> Self {
        Overflow::Shrink { min: 0.4 }
    }
}

/// One table cell as layout sees it: a box (mm from the writable top-left, y down) holding
/// `rows` writing rows inside its padding, with its own size, alignment and overflow policy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub rows: u32,
    /// (left, top, right, bottom) mm.
    pub padding: (f32, f32, f32, f32),
    pub align: Align,
    pub valign: VAlign,
    /// Character size relative to the document's.
    pub scale: f32,
    pub overflow: Overflow,
}

impl Default for CellBox {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, w: 10.0, h: 10.0, rows: 1, padding: (1.0, 0.0, 1.0, 0.0), align: Align::Left, valign: VAlign::Top, scale: 1.0, overflow: Overflow::default() }
    }
}

/// How a cell's text was finally set: size relative to the document's, and rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellFit {
    pub scale: f32,
    pub rows: u32,
}

/// A filled table cell after layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellInfo {
    pub page: usize,
    /// Index into the template page's cells.
    pub cell: usize,
    /// Which `CELL_BREAK`-separated segment of the text this is.
    pub seg: usize,
    /// Its chars: `start..end` (`end` is the break, or the text end).
    pub start: usize,
    pub end: usize,
    /// (left, top, right, bottom) in machine mm.
    pub rect: (f32, f32, f32, f32),
    pub fit: CellFit,
    /// First char that did not fit (not written); `None` when everything fits.
    pub overflow_from: Option<usize>,
}

/// One stroke of an inline table frame: its index in that page's `strokes` and its original
/// endpoints (layout coordinates) before any output-order reversal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameLine {
    pub stroke: usize,
    pub a: (f32, f32),
    pub b: (f32, f32),
}

/// An inline table's frame strokes on one page (a table split across pages has one group per
/// page part), tagged by its anchor char.
#[derive(Debug, Clone, PartialEq)]
pub struct TableFrame {
    pub page: usize,
    pub anchor: usize,
    pub lines: Vec<FrameLine>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub pages: Vec<Page>,
    /// Characters with no glyph in the font (each skipped with a space-width advance), deduped,
    /// in first-seen order.
    pub missing: Vec<char>,
    /// Index of every character drawn as a 缺字 placeholder (no font has it), in text order.
    pub missing_at: Vec<usize>,
    /// One box per input character (glyphs, spaces, newlines, missing glyphs), in text order.
    pub boxes: Vec<CharBox>,
    /// Every line, in order; caret positions on a line are `start..=end` (char indices).
    pub lines: Vec<LineInfo>,
    /// Layout origin (machine mm): caret x on an empty line.
    pub origin: (f32, f32),
    /// Lines that still start with a closing mark or end with an opening mark after a wrap
    /// (避头尾 off, or nothing could be moved): the 位置合理性检测 badge.
    pub punct_issues: Vec<usize>,
    /// Laid out on a composition grid (one character per cell).
    pub grid: bool,
    /// Table forms: every filled cell, in writing order.
    pub cells: Vec<CellInfo>,
    /// Inline table frame strokes per page, in layout order (for path-plan ordering in output).
    pub table_frames: Vec<TableFrame>,
    /// Objects that could not be drawn: (anchor char index, message), e.g. a Mermaid syntax error.
    pub block_errors: Vec<(usize, String)>,
    /// The spaces left for pictures, in text order (the picture sheet prints them at these sizes).
    pub pictures: Vec<PictureSlot>,
}

impl Document {
    /// Cells whose text does not fit (the 内容溢出 badge).
    pub fn overflowing(&self) -> impl Iterator<Item = &CellInfo> {
        self.cells.iter().filter(|c| c.overflow_from.is_some())
    }
}

/// Where one input character sits (machine mm; y up, so `top > bottom`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharBox {
    pub page: usize,
    pub line: usize,
    pub x0: f32,
    pub x1: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineInfo {
    pub page: usize,
    pub top: f32,
    pub bottom: f32,
    /// First char index on the line.
    pub start: usize,
    /// Caret index at the line's end: the index of its '\n', or of the first char of the next
    /// (wrapped) line, or the text length on the last line.
    pub end: usize,
    /// Right edge of the line's writing space (machine mm); infinite when unbounded.
    pub right: f32,
}

/// A caret position on the page (machine mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub page: usize,
    pub line: usize,
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Document {
    /// Line holding caret index `i`. At a wrap boundary the caret belongs to the next line.
    pub fn line_of(&self, i: usize) -> usize {
        self.lines
            .iter()
            .rposition(|l| l.start <= i && i <= l.end)
            .unwrap_or(self.lines.len().saturating_sub(1))
    }

    /// Caret geometry for index `i` (0..=text length).
    pub fn caret(&self, i: usize) -> Caret {
        let li = self.line_of(i);
        let Some(l) = self.lines.get(li) else {
            return Caret { page: 0, line: 0, x: self.origin.0, top: self.origin.1, bottom: self.origin.1 - 10.0 };
        };
        let x = match self.boxes.get(i) {
            Some(b) if b.line == li => b.x0,
            _ if i > l.start => self.boxes[i - 1].x1,
            _ => self.origin.0,
        };
        Caret { page: l.page, line: li, x, top: l.top, bottom: l.bottom }
    }

    /// Nearest caret index on line `li` for x (mm).
    pub fn index_on_line(&self, li: usize, x: f32) -> usize {
        let l = self.lines[li];
        self.boxes[l.start..l.end].iter().position(|b| x < (b.x0 + b.x1) / 2.0).map_or(l.end, |k| l.start + k)
    }

    /// How far x (mm) is from the span of line `li`'s char boxes and caret stops: 0 inside it,
    /// ∞ when the line has none (an empty last table cell never takes a click from its row).
    fn x_distance(&self, li: usize, x: f32) -> f32 {
        let l = self.lines[li];
        let end = (l.end + 1).min(self.boxes.len());
        let span = self.boxes.get(l.start.min(end)..end).into_iter().flatten().filter(|b| b.line == li).fold(None, |s: Option<(f32, f32)>, b| {
            Some(s.map_or((b.x0, b.x1), |(a, c)| (a.min(b.x0), c.max(b.x1))))
        });
        span.map_or(f32::INFINITY, |(a, b)| (a - x).max(x - b).max(0.0))
    }

    /// Caret index for a point on `page` (mm): the line under y (or the nearest), then nearest x.
    /// Lines side by side at the same height (the cells of a table row, ruled columns) go by x.
    pub fn index_at(&self, page: usize, x: f32, y: f32) -> usize {
        let dy = |l: &LineInfo| if y <= l.top && y >= l.bottom { 0.0 } else { (y - (l.top + l.bottom) / 2.0).abs() };
        let on_page = || self.lines.iter().enumerate().filter(|(_, l)| l.page == page);
        let nearest = on_page().map(|(_, l)| dy(l)).fold(f32::INFINITY, f32::min);
        let best = on_page()
            .filter(|(_, l)| dy(l) <= nearest + 1e-3)
            .min_by(|(a, _), (b, _)| self.x_distance(*a, x).total_cmp(&self.x_distance(*b, x)))
            .map(|(i, _)| i);
        match best {
            Some(li) => self.index_on_line(li, x),
            None => self.boxes.len(),
        }
    }

    /// Caret index one line up (`dir < 0`) or down, keeping x; clamps to start / end of text.
    pub fn vertical_move(&self, i: usize, dir: i32) -> usize {
        let li = self.line_of(i) as i64 + dir as i64;
        if li < 0 {
            return 0;
        }
        if li as usize >= self.lines.len() {
            return self.boxes.len();
        }
        self.index_on_line(li as usize, self.caret(i).x)
    }

    /// (min_x, min_y, max_x, max_y) over every point on every page, in machine mm; `None` when
    /// nothing is drawn. Pages share one coordinate frame (each sheet is drawn from the origin).
    pub fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut it = self.pages.iter().flat_map(|p| p.strokes.iter().flatten());
        let &(x, y) = it.next()?;
        Some(it.fold((x, y, x, y), |(a, b, c, d), &(x, y)| (a.min(x), b.min(y), c.max(x), d.max(y))))
    }

    pub fn stroke_count(&self) -> usize {
        self.pages.iter().map(|p| p.strokes.len()).sum()
    }
}

/// Writable area measured from `origin`: x grows right, y grows *down* the page (mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageBox {
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub struct PageParams {
    /// mm per glyph unit (character size). ChiXie3 derives it from font size × PXScale; the
    /// calibrated value comes from M1 (see docs/protocol.md). TODO: verify against capture A.
    pub mm_per_unit: f32,
    /// Extra mm added after each glyph's advance (字间距). Added on top of 随机排布's jitter
    /// spacing; grid and table cells keep their own pitch.
    pub char_spacing: f32,
    /// Advance in mm for ' ' when the font has no space glyph, and for missing characters.
    pub space_width: f32,
    /// Baseline-to-baseline distance in mm for '\n' and wrapping.
    pub line_height: f32,
    /// Machine mm where the first glyph's (0,0) lands.
    pub origin: (f32, f32),
    /// `None`: one unbounded page (CLI default). `Some`: wrap at `width`, new page past `height`.
    pub page: Option<PageBox>,
    /// Handwriting jitter. When enabled it replaces `space_width` and adds its own per-char
    /// spacing (`char_spacing` still applies).
    pub style: HandwritingStyle,
    pub deformation: Deformation,
    /// Line placement; anything but `Free` needs `page`.
    pub ruling: Ruling,
    /// 避头尾: never start a wrapped line with a closing mark or end one with an opening mark
    /// (ruled/free: pull chars down; grid: hang closing marks in the last cell).
    pub kinsoku: bool,
    /// Grid: two Latin letters share a cell like two digits do.
    pub grid_pair_letters: bool,
    /// Grid: a word (jieba, feature `segment`) that would cross a row end starts the next row.
    pub grid_keep_words: bool,
    /// Free ruling: after an object the text goes on at the next multiple of `line_height`
    /// (a table cell's own layout, whose lines are the table's rows).
    pub row_grid: bool,
}

impl Default for PageParams {
    fn default() -> Self {
        Self {
            mm_per_unit: 1.0,
            char_spacing: 0.0,
            space_width: 3.5,
            line_height: 10.0,
            origin: (0.0, 0.0),
            page: None,
            style: HandwritingStyle::default(),
            deformation: Deformation::default(),
            ruling: Ruling::Free,
            kinsoku: false,
            grid_pair_letters: false,
            grid_keep_words: false,
            row_grid: false,
        }
    }
}

impl PageParams {
    /// The deformation for `c`: English letters and digits may have their own.
    pub fn deformation_for(&self, c: char) -> &Deformation {
        self.style.script_of(c).and_then(|s| s.deformation.as_ref()).unwrap_or(&self.deformation)
    }

    /// Any script deforms its glyphs.
    pub fn any_deformation(&self) -> bool {
        self.deformation.is_active() || [&self.style.english, &self.style.number].iter().any(|s| s.deformation.as_ref().is_some_and(Deformation::is_active))
    }

    /// Glyph strokes change before placement (变形 or 连笔) for some char.
    pub fn reshapes(&self) -> bool {
        self.any_deformation() || self.style.cursive.enabled
    }

    /// Glyph strokes change before placement for `c`.
    pub fn reshapes_char(&self, c: char) -> bool {
        self.deformation_for(c).is_active() || self.style.cursive.enabled
    }

    /// `strokes` of `c` after 变形 and 连笔, each from its own stream keyed by `id`. `sy`: mm per
    /// glyph unit.
    pub fn reshape(&self, strokes: &[Stroke], c: char, sy: f32, id: u64) -> Vec<Stroke> {
        let d = self.deformation_for(c);
        // A script's own deformation (英文 / 数字) warps its chars like Chinese ones.
        let own = self.style.script_of(c).is_some_and(|s| s.deformation.is_some());
        let out = if d.is_active() { d.apply(strokes, is_cjk(c) || own, sy, &mut rng_for(self.style.seed, SALT_DEFORM, id)) } else { strokes.to_vec() };
        if self.style.cursive.enabled {
            self.style.cursive.join(&out, EM_UNITS, &mut rng_for(self.style.seed, crate::handwriting::SALT_CURSIVE, id))
        } else {
            out
        }
    }
}

/// Lay out `text` with `font`, using character positions as ids (`0..n`). Unknown characters
/// advance like a space and are listed in `Document::missing`. See [`layout_ids`].
pub fn layout(text: &str, font: &(impl Glyphs + ?Sized), p: &PageParams) -> Document {
    let chars: Vec<char> = text.chars().collect();
    let ids: Vec<u64> = (0..chars.len() as u64).collect();
    layout_ids(&chars, &ids, font, p)
}

/// Lay out `chars` with stable per-character `ids` (same length). Each character's jitter and
/// deformation come from its own id-keyed random stream, so editing one character never moves the
/// others; a line's start offset is keyed by the id of its first character.
///
/// With jitter and deformation off, every coordinate uses the original expressions (see module
/// docs), so the output stays byte-identical to the pre-refactor pipeline.
pub fn layout_ids(chars: &[char], ids: &[u64], font: &(impl Glyphs + ?Sized), p: &PageParams) -> Document {
    layout_doc(chars, ids, &[], font, p)
}

/// [`layout_ids`] with paragraph formatting: `paras[k]` applies to the k-th `'\n'`-separated
/// paragraph (missing entries are left-aligned with the default indent).
pub fn layout_doc(chars: &[char], ids: &[u64], paras: &[Para], font: &(impl Glyphs + ?Sized), p: &PageParams) -> Document {
    layout_flow(&Flow { chars, ids, paras, ..Default::default() }, font, p)
}

/// Everything layout reads from a document.
#[derive(Debug, Clone, Copy, Default)]
pub struct Flow<'a> {
    pub chars: &'a [char],
    /// One stable id per char.
    pub ids: &'a [u64],
    /// One per paragraph; missing entries use the default.
    pub paras: &'a [Para],
    /// 合并内容: `joins[k]` puts char `k + 1` in the same grid cell as char `k`. Missing = false.
    pub joins: &'a [bool],
    /// 字符微调 per char; missing or `None` = untouched.
    pub tuning: &'a [Option<Tuning>],
    /// 字符格式 per char; missing or `None` = plain.
    pub styles: &'a [Option<CharStyle>],
    /// Deformed glyphs from earlier layouts (the editor keeps one per font set).
    pub deform_cache: Option<&'a DeformCache>,
    /// The object of each [`OBJECT`] char; missing or `None` = not an object.
    pub blocks: &'a [Option<&'a Block>],
}

/// Half-width in a grid: two in a row share one cell. Digits and the half space always;
/// Latin letters when `letters` (参数设置 › 数字/字母两个一格).
pub fn half_width(c: char, letters: bool) -> bool {
    c.is_ascii_digit() || c == HALF_SPACE || (letters && c.is_ascii_alphabetic())
}

/// 半格空格 (Shift+Space): half as wide as a space.
pub const HALF_SPACE: char = '\u{2009}';

/// Lay out a [`Flow`]. See [`layout_ids`].
///
/// Table forms: cells whose text overflows are fitted by their policy (shrink, more rows) with a
/// few extra passes; every segment always lands in the same cell, so the cells are searched
/// together and independently.
pub fn layout_flow(f: &Flow, font: &(impl Glyphs + ?Sized), p: &PageParams) -> Document {
    let Ruling::Table { pages } = &p.ruling else { return layout_pass(f, font, p, &[]) };
    let pages: Vec<Vec<CellBox>> = pages.iter().filter(|c| !c.is_empty()).cloned().collect();
    if pages.is_empty() {
        return layout_pass(f, font, &PageParams { ruling: Ruling::Free, ..p.clone() }, &[]);
    }
    let q = PageParams { ruling: Ruling::Table { pages: pages.clone() }, ..p.clone() };
    let doc = layout_pass(f, font, &q, &[]);
    let boxed = |c: &CellInfo| pages[c.page % pages.len()][c.cell];
    let todo: Vec<(usize, CellBox)> = doc.overflowing().map(|c| (c.seg, boxed(c))).filter(|(_, b)| b.overflow != Overflow::Clip).collect();
    if todo.is_empty() {
        return doc;
    }
    let segs = doc.cells.iter().map(|c| c.seg + 1).max().unwrap_or(0);
    let mut fits: Vec<Option<CellFit>> = vec![None; segs];
    let fits_now = |d: &Document, seg: usize| d.cells.iter().any(|c| c.seg == seg && c.overflow_from.is_none());
    // 方案1: binary search for the largest size that fits (≥ min).
    let shrink: Vec<(usize, f32, u32)> = todo.iter().filter_map(|&(seg, b)| match b.overflow {
        Overflow::Shrink { min } => Some((seg, min.clamp(0.05, 1.0), b.rows.max(1))),
        _ => None,
    }).collect();
    let mut range: Vec<(f32, f32)> = shrink.iter().map(|&(_, min, _)| (min, 1.0)).collect();
    if !shrink.is_empty() {
        for _ in 0..8 {
            for (k, &(seg, _, rows)) in shrink.iter().enumerate() {
                fits[seg] = Some(CellFit { scale: (range[k].0 + range[k].1) / 2.0, rows });
            }
            let d = layout_pass(f, font, &q, &fits);
            for (k, &(seg, ..)) in shrink.iter().enumerate() {
                let mid = (range[k].0 + range[k].1) / 2.0;
                if fits_now(&d, seg) { range[k].0 = mid } else { range[k].1 = mid }
            }
        }
        for (k, &(seg, _, rows)) in shrink.iter().enumerate() {
            fits[seg] = Some(CellFit { scale: range[k].0, rows });
        }
    }
    // 方案2: the fewest extra rows that fit; characters shrink in step with the rows.
    let mut grow: Vec<(usize, u32, u32)> = todo.iter().filter_map(|&(seg, b)| match b.overflow {
        Overflow::AddRows { max } => Some((seg, b.rows.max(1), max.max(b.rows.max(1)))),
        _ => None,
    }).collect();
    let mut extra = 1;
    while !grow.is_empty() {
        for &(seg, rows, max) in &grow {
            let r = (rows + extra).min(max);
            fits[seg] = Some(CellFit { scale: rows as f32 / r as f32, rows: r });
        }
        let d = layout_pass(f, font, &q, &fits);
        grow.retain(|&(seg, rows, max)| !fits_now(&d, seg) && rows + extra < max);
        extra += 1;
    }
    layout_pass(f, font, &q, &fits)
}

/// One layout pass; `fits[seg]` overrides a table cell's size and rows.
/// The base character and 上标 / 下标 of a Unicode superscript or subscript (`²` → `2` raised,
/// `₂` → `2` lowered).
pub fn script_base(c: char) -> Option<(char, Script)> {
    let sup = |b: char| Some((b, Script::Super));
    let sub = |b: char| Some((b, Script::Sub));
    match c {
        '\u{00B9}' => sup('1'),
        '\u{00B2}' => sup('2'),
        '\u{00B3}' => sup('3'),
        '\u{2070}' => sup('0'),
        '\u{2071}' => sup('i'),
        '\u{2074}'..='\u{2079}' => sup(char::from_u32(c as u32 - 0x2074 + '4' as u32)?),
        '\u{207A}' => sup('+'),
        '\u{207B}' => sup('-'),
        '\u{207C}' => sup('='),
        '\u{207D}' => sup('('),
        '\u{207E}' => sup(')'),
        '\u{207F}' => sup('n'),
        '\u{2080}'..='\u{2089}' => sub(char::from_u32(c as u32 - 0x2080 + '0' as u32)?),
        '\u{208A}' => sub('+'),
        '\u{208B}' => sub('-'),
        '\u{208C}' => sub('='),
        '\u{208D}' => sub('('),
        '\u{208E}' => sub(')'),
        '\u{2090}' => sub('a'),
        '\u{2091}' => sub('e'),
        '\u{2092}' => sub('o'),
        '\u{2093}' => sub('x'),
        '\u{2095}' => sub('h'),
        '\u{2096}' => sub('k'),
        '\u{2097}' => sub('l'),
        '\u{2098}' => sub('m'),
        '\u{2099}' => sub('n'),
        '\u{209A}' => sub('p'),
        '\u{209B}' => sub('s'),
        '\u{209C}' => sub('t'),
        _ => None,
    }
}

/// A flow whose Unicode super/subscripts the fonts lack (`²`, `₂`, `ⁿ`, …) are drawn as their
/// base character set 上标 / 下标 (smaller, raised or lowered), like Word's formatting, instead of
/// a missing box; `None` when there are none. The text itself never changes.
fn script_fallback(f: &Flow, font: &(impl Glyphs + ?Sized)) -> Option<(Vec<char>, Vec<Option<CharStyle>>)> {
    let swap = |i: usize| -> Option<(char, Script)> {
        let (c, id) = (f.chars[i], f.ids[i]);
        let (base, script) = script_base(c)?;
        (font.glyph(c, id).is_none() && font.glyph(base, id).is_some()).then_some((base, script))
    };
    let first = (0..f.chars.len()).find(|&i| swap(i).is_some())?;
    let mut chars = f.chars.to_vec();
    let mut styles: Vec<Option<CharStyle>> = (0..chars.len()).map(|i| f.styles.get(i).copied().flatten()).collect();
    for i in first..chars.len() {
        if let Some((base, script)) = swap(i) {
            chars[i] = base;
            styles[i] = Some(CharStyle { script, ..styles[i].unwrap_or_default() });
        }
    }
    Some((chars, styles))
}

fn layout_pass(f: &Flow, font: &(impl Glyphs + ?Sized), p: &PageParams, fits: &[Option<CellFit>]) -> Document {
    if let Some((chars, styles)) = script_fallback(f, font) {
        return layout_pass(&Flow { chars: &chars, styles: &styles, ..*f }, font, p, fits);
    }
    let Flow { chars, ids, paras, joins, tuning, styles, deform_cache, blocks } = *f;
    if let Some(c) = deform_cache {
        c.begin(p);
    }
    assert_eq!(chars.len(), ids.len(), "one id per character");
    let para = |k: usize| paras.get(k).copied().unwrap_or_default();
    let join = |k: usize| joins.get(k).copied().unwrap_or(false);
    // 中英文分开设置: a letter's or digit's own size and baseline ride on its 字符格式 and 字符微调.
    let script = |k: usize| p.style.script_of(chars[k]).filter(|s| s.moves_glyph());
    let tune = |k: usize| {
        let mut t = tuning.get(k).copied().flatten().unwrap_or_default();
        if let Some(s) = script(k) {
            t.dy_mm -= s.baseline_mm;
        }
        t
    };
    let style = |k: usize| {
        let mut st = styles.get(k).copied().flatten().unwrap_or_default();
        if let Some(s) = script(k) {
            st.scale *= s.scale_pct / 100.0;
        }
        st
    };
    let mut para_ix = 0;
    let mut s = p.mm_per_unit;
    let table = matches!(p.ruling, Ruling::Table { .. });
    let (ox, oy) = p.origin;
    let jitter_on = p.style.enabled;
    let deform_on = p.reshapes();
    let mut jit = Jitter::new(&p.style);
    if table || matches!(p.ruling, Ruling::Grid { .. }) {
        jit = jit.without_drift();
    }

    let grid = match p.ruling {
        Ruling::Grid { cols, cell, gap, .. } if p.page.is_some() => Some((cols.max(1), cell.0, gap.0)),
        _ => None,
    };
    let mut pen = Pen {
        p,
        deform_cache,
        chars,
        ids,
        styles,
        align: para(0).align,
        line_stroke: 0,
        pitch: grid.map(|(_, cw, cg)| cw + cg),
        doc: Document { origin: p.origin, grid: grid.is_some(), ..Default::default() },
        page: Page::default(),
        page_ix: 0,
        cx: 0.0,
        line_top: 0.0,
        line_start: 0,
        slot: 0,
        col: 0,
        rows: 0,
        line_x: 0.0,
        line_w: f32::INFINITY,
        row_top: 0.0,
        row_h: p.line_height,
        text_top: 0.0,
        em: EM_UNITS * s,
        scale: s,
        fits,
        cell: 0,
        seg: 0,
        cell_first_line: 0,
        cell_first_stroke: 0,
        cell_first_char: 0,
        overflow_from: None,
    };
    pen.rows = pen.rows_for(0);
    pen.enter_slot();
    pen.page_guides();
    if table {
        pen.start_cell(0);
        s = pen.scale;
    }
    let mut prev: Option<char> = None;
    // Jitter: the next placed character starts a line (and maybe a paragraph).
    // Table cells never take a first-line indent.
    let (mut fresh_line, mut fresh_paragraph) = (true, !table);
    // Grid: closing marks hung past the row's last cell so far.
    let mut hung = 0u32;
    // Grid with 作文格分词: where each word starting at a char ends.
    let words = if grid.is_some() && p.grid_keep_words { segment::word_ends(chars) } else { Vec::new() };
    // Grid: the open shared cell (x, next slot, slots, squeezed 合并内容 run vs half-width pair).
    let mut shared: Option<(f32, usize, usize, bool)> = None;
    // Scales for a char in a shared cell's slot `w` mm wide: a 合并内容 run is squeezed across;
    // a half-width char keeps its size unless it would not fit.
    let slot_scale = |s: f32, g: Option<&Glyph>, squeeze: bool, n: usize, w: f32| {
        if squeeze {
            return (s / n as f32, s);
        }
        let fit = g.map_or(s, |g| if g.advance > 0.0 { s.min(0.9 * w / g.advance) } else { s });
        (fit, fit)
    };

    // A `while` loop: 避头尾 can step back and lay a few chars again on the next line. Every
    // char's randomness is keyed by its id, so laying it again gives the same strokes.
    let mut next = 0;
    while next < chars.len() {
        let i = next;
        next += 1;
        let (ch, id) = (chars[i], ids[i]);
        // Strokes so far belong to the previous character (before any page break below).
        if i > 0 {
            pen.tag_strokes(i - 1);
        }
        // Inline tables and flowcharts (not on grids or table forms) are laid out whole.
        if ch == OBJECT
            && !table
            && grid.is_none()
            && let Some(b) = blocks.get(i).copied().flatten()
            && let Some((after, newlines)) = block::lay(&mut pen, f, font, i, b)
        {
            next = after;
            para_ix += newlines;
            (fresh_line, fresh_paragraph) = (true, false);
            prev = None;
            continue;
        }
        if fresh_line && ch != '\n' {
            if jitter_on {
                if fresh_paragraph && crate::handwriting::starts_question(&chars[i..]) {
                    jit.reset_drift();
                }
                pen.cx = jit.line_start(id);
            }
            let indent = if fresh_paragraph { para(para_ix).first_indent.or_else(|| if jitter_on { jit.indent(id) } else { None }) } else { None };
            match (indent, grid) {
                (Some(_), Some((cols, ..))) => pen.col = 2.min(cols - 1),
                (Some(w), None) => pen.cx += w,
                (None, _) => {}
            }
            fresh_line = false;
            fresh_paragraph = false;
        }
        let x0 = pen.cx;
        if let (Some((cols, cw, cg)), false) = (grid, ch == '\n' || ch == CELL_BREAK) {
            // One character per cell, centred; spaces and missing glyphs take a cell too.
            // 合并内容 groups and pairs of half-width chars share one cell, one slot each.
            if let Some((cell_x, slot, n, squeeze)) = shared {
                let w = cw / n as f32;
                let x = cell_x + w * slot as f32;
                let (sx, sy) = slot_scale(s, font.glyph(ch, id), squeeze, n, w);
                let adv = font.glyph(ch, id).map_or(0.0, |g| g.advance * sx);
                draw_char(&mut pen, font, &mut jit, ch, id, x + (w - adv) / 2.0, sx, sy, 0.0, tune(i), style(i));
                pen.cx = x + w;
                pen.push_box(x);
                shared = (slot + 1 < n).then_some((cell_x, slot + 1, n, squeeze));
                prev = Some(ch);
                continue;
            }
            if pen.col >= cols {
                if p.kinsoku && kinsoku::is_closing(ch) && hung < 2 && i > pen.line_start {
                    // 避头尾 in a grid: hang the mark in the lower right of the row's last cell
                    // (half size; a second one beside it), as composition paper is written.
                    let x = (cols - 1) as f32 * (cw + cg) + cw * (0.5 + 0.25 * hung as f32);
                    let lower = pen.em * 0.5;
                    draw_char(&mut pen, font, &mut jit, ch, id, x, s * 0.5, s * 0.5, lower, tune(i), style(i));
                    pen.cx = x + cw * 0.25;
                    pen.push_box(x);
                    hung += 1;
                    prev = Some(ch);
                    continue;
                }
                pen.newline(i, i);
            } else if p.kinsoku && pen.col + 1 == cols && pen.col > 0 && kinsoku::is_opening(ch) && chars.get(i + 1).is_some_and(|&c| c != '\n') {
                // An opening mark never takes a row's last cell; it starts the next row.
                pen.newline(i, i);
            }
            // 作文格分词: a word that fits a row but not the rest of this one starts the next.
            if let Some(&Some(end)) = words.get(i)
                && pen.col > 0
                && ((end - i) as u32) <= cols
                && pen.col + (end - i) as u32 > cols
            {
                pen.newline(i, i);
            }
            hung = 0;
            let cell_x = pen.col as f32 * (cw + cg);
            // Chars sharing this cell: a 合并内容 run, or two half-width chars.
            let n = if join(i) {
                (i..chars.len()).take_while(|&k| join(k) && chars.get(k + 1).is_some_and(|&c| c != '\n')).count() + 1
            } else if half_width(ch, p.grid_pair_letters) && chars.get(i + 1).is_some_and(|&c| half_width(c, p.grid_pair_letters)) {
                2
            } else {
                1
            };
            if n > 1 {
                let w = cw / n as f32;
                let (sx, sy) = slot_scale(s, font.glyph(ch, id), join(i), n, w);
                let adv = font.glyph(ch, id).map_or(0.0, |g| g.advance * sx);
                draw_char(&mut pen, font, &mut jit, ch, id, cell_x + (w - adv) / 2.0, sx, sy, 0.0, tune(i), style(i));
                pen.cx = cell_x + w;
                pen.col += 1;
                pen.push_box(cell_x);
                shared = Some((cell_x, 1, n, join(i)));
                prev = Some(ch);
                continue;
            }
            if ch != ' ' {
                let st = style(i);
                let adv = font.glyph(ch, id).map_or(0.0, |g| g.advance * s * st.factor());
                draw_char(&mut pen, font, &mut jit, ch, id, cell_x + (cw - adv) / 2.0, s, s, 0.0, tune(i), st);
            }
            pen.cx = cell_x + cw;
            pen.col += 1;
            pen.push_box(cell_x);
            prev = Some(ch);
            continue;
        }
        match ch {
            '\n' => {
                pen.push_box(x0);
                pen.newline(i, i + 1);
                para_ix += 1;
                jit.paragraph_break(i == 0 || chars[i - 1] == '\n');
                if !table {
                    pen.align = para(para_ix).align;
                }
                (fresh_line, fresh_paragraph) = (true, !table);
                prev = None;
                continue;
            }
            CELL_BREAK => {
                pen.push_box(x0);
                if table {
                    pen.next_cell(i, i + 1);
                    s = pen.scale;
                } else {
                    // Outside a table form a cell break reads as a line break.
                    pen.newline(i, i + 1);
                }
                fresh_line = true;
                prev = None;
                continue;
            }
            ' ' => {
                let f = style(i).factor();
                if jitter_on {
                    pen.cx += jit.space(prev, id) * f;
                } else {
                    pen.cx += font.space().map(|gl| gl.advance * s).unwrap_or(p.space_width) * f;
                }
                pen.cx += p.char_spacing;
                pen.push_box(x0);
                continue;
            }
            // A stray object marker (half-deleted table, object on a grid) draws nothing.
            OBJECT | TABLE_END => {
                pen.push_box(x0);
                continue;
            }
            HALF_SPACE => {
                let full = (if jitter_on { jit.space(prev, id) } else { font.space().map(|gl| gl.advance * s).unwrap_or(p.space_width) }) + p.char_spacing;
                pen.cx += full / 2.0;
                pen.push_box(x0);
                continue;
            }
            _ => {}
        }
        let t = tune(i);
        let st = style(i);
        // A formatted char's size: exactly `s` when plain (keeps the golden bytes).
        let sf = if st.is_plain() { s } else { s * st.factor() };
        let gap_mm = (if jitter_on { (p.style.char_spacing_en.min + p.style.char_spacing_en.max) * 0.5 } else { 0.0 }) + p.char_spacing;
        let arrow_glyph = t.arrow.and_then(|span| crate::font::spanned_arrow(font, id, span, if sf > 1e-6 { gap_mm / sf } else { 0.0 }));
        let glyph = arrow_glyph.as_ref().or_else(|| font.glyph(ch, id));
        let Some(glyph) = glyph else {
            if !pen.doc.missing.contains(&ch) {
                pen.doc.missing.push(ch);
            }
            pen.doc.missing_at.push(i);
            if jitter_on {
                pen.cx += jit.space(Some(ch), id);
            } else {
                pen.cx += p.space_width;
            }
            pen.cx += p.char_spacing;
            pen.push_box(x0);
            prev = Some(ch);
            continue;
        };
        // Wrap before a glyph that would cross the right edge (never on an empty line).
        if p.page.is_some() && pen.cx > 0.0 && pen.cx + glyph.advance * sf > pen.line_w {
            // A run of ASCII letters and digits (`24H`, `hello`) moves down whole, unless it
            // fills the line on its own; then 避头尾 may pull a little more.
            let b = kinsoku::word_start(chars, pen.line_start, i);
            let b = if p.kinsoku { kinsoku::break_before(chars, pen.line_start, b) } else { b };
            if b < i {
                // Take chars b..i off this line and lay them again from the next one.
                pen.truncate_to(b);
                pen.newline(b, b);
                fresh_line = true;
                prev = Some(chars[b - 1]);
                next = b;
                continue;
            }
            pen.newline(i, i);
            if jitter_on {
                pen.cx = jit.line_start(id);
            }
        }
        let x0 = pen.cx;
        // `line_x + cx` is exactly `cx` on Free ruling (line_x = 0), keeping the golden bytes.
        let (cx, line_top) = (pen.line_x + pen.cx, pen.text_top);
        if !t.is_identity() || !st.is_plain() {
            // 字符微调: drawn like a grid cell's char (same jitter and deformation), moved,
            // resized and re-rolled; the tuning leaves the advance, so neighbours stay put.
            // 字符格式 sizes the char and its advance.
            draw_char(&mut pen, font, &mut jit, ch, id, cx, s, s, 0.0, t, st);
            pen.cx += glyph.advance * sf + if jitter_on { jit.spacing(ch, id) } else { 0.0 } + p.char_spacing;
        } else if !jitter_on && !deform_on {
            for stroke in &glyph.strokes {
                pen.page.strokes.push(
                    stroke
                        .iter()
                        .map(|&(gx, gy)| (ox + cx + gx * s, oy - (line_top + gy * s)))
                        .collect(),
                );
            }
            pen.cx += glyph.advance * s + p.char_spacing;
        } else {
            let voff = if jitter_on { jit.vertical_for(ch, id, pen.cx, pen.line_w) } else { 0.0 };
            let cjk = is_cjk(ch);
            let make = || p.reshape(&glyph.strokes, ch, s, id);
            let strokes = match deform_cache.filter(|_| deform_on) {
                Some(c) => c.get_or((std::ptr::from_ref(glyph) as usize, id, s.to_bits(), cjk), make),
                None => std::sync::Arc::new(make()),
            };
            for stroke in strokes.iter() {
                pen.page.strokes.push(
                    stroke
                        .iter()
                        .map(|&(gx, gy)| (ox + cx + gx * s, oy - (line_top + voff + gy * s)))
                        .collect(),
                );
            }
            pen.cx += glyph.advance * s + if jitter_on { jit.spacing(ch, id) } else { 0.0 } + p.char_spacing;
        }
        pen.push_box(x0);
        prev = Some(ch);
    }
    pen.tag_strokes(chars.len().saturating_sub(1));
    pen.close_line(chars.len(), false);
    if table {
        pen.finish_cell(chars.len());
    }
    let mut doc = pen.doc;
    doc.pages.push(pen.page);
    doc.punct_issues = kinsoku::issues(chars, &doc.lines);
    doc
}

