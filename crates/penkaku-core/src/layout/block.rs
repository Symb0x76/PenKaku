//! Objects in the text flow, drawn by the pen: inline tables (borders plus each cell's text laid
//! out as its own little document) and flowcharts. Both start on a fresh line; their strokes
//! are tagged to the [`OBJECT`] char except cell text, which keeps its own chars.

use super::pen::Pen;
use super::{Align, Block, CharBox, CharStyle, Document, EM_UNITS, Flow, FrameLine, LineInfo, PageBox, PageParams, Para, PictureSlot, Ruling, TableFrame, layout_pass, table_cells};
use crate::diagram::{self, mermaid};
use crate::font::fontset::Glyphs;
use crate::handwriting::{SALT_FRAME, rng_for};

type Pt = (f32, f32);

/// Lay out the object at char `i`. Returns the index after it and the number of `'\n'` it
/// swallowed, or `None` when it is malformed (a table without its end) and is skipped as text.
pub(super) fn lay(pen: &mut Pen, f: &Flow, font: &(impl Glyphs + ?Sized), i: usize, b: &Block) -> Option<(usize, usize)> {
    match b {
        Block::Table { cols, borders } => {
            let picture = |k: usize| matches!(f.blocks.get(k), Some(Some(Block::Picture { .. })));
            let end = super::table_end(f.chars, i, picture)?;
            let framed = super::table_borders(f.chars, i, end, *borders, picture);
            start_fresh(pen, i);
            lay_table(pen, f, font, i, end, cols, framed);
            Some((end + 1, f.chars[i..end].iter().filter(|&&c| c == '\n').count()))
        }
        Block::Diagram { source } => {
            start_fresh(pen, i);
            lay_diagram(pen, f, font, i, source);
            Some((i + 1, 0))
        }
        &Block::Picture { w_mm, h_mm, number, .. } => {
            start_fresh(pen, i);
            lay_picture(pen, f, font, i, (w_mm, h_mm), number);
            Some((i + 1, 0))
        }
    }
}

/// End the current line unless it is empty, so the object starts on its own.
fn start_fresh(pen: &mut Pen, i: usize) {
    if i > pen.line_start {
        pen.newline(i, i);
    }
}

/// `s[r]`, clamped (per-char side tables may be shorter than the text).
fn part<T>(s: &[T], r: std::ops::Range<usize>) -> &[T] {
    let n = s.len();
    &s[r.start.min(n)..r.end.min(n)]
}

/// Line pitch of the ruling: Free uses the line height, ruled paper its row pitch.
fn pitch(pen: &Pen) -> f32 {
    match pen.p.ruling {
        Ruling::Rows { .. } => pen.row_h,
        _ => pen.p.line_height,
    }
}

/// Move to a place where `h` mm (`slots` ruled rows) fit below; returns the top (mm, y down).
/// Free: the current line top, or a new page. Ruled: the current row, or the next column/page.
fn make_room(pen: &mut Pen, h: f32, slots: usize) -> f32 {
    match pen.p.ruling {
        Ruling::Rows { columns, .. } => {
            let n = pen.rows.max(1) as usize;
            let r = pen.slot % n;
            if r > 0 && r + slots > n {
                pen.slot = (pen.slot / n + 1) * n;
                if pen.slot >= n * columns.max(1) as usize {
                    pen.new_page();
                }
                pen.enter_slot();
            }
            pen.row_top
        }
        _ => {
            if let Some(b) = pen.p.page
                && pen.line_top > 0.0
                && pen.line_top + h > b.height
            {
                pen.new_page();
                pen.enter_slot();
            }
            pen.line_top
        }
    }
}

/// After an object `bottom` mm down (its last ruled row: `last_slot`): the open line becomes the
/// object's last band, so the `'\n'` after it moves to the line below.
fn leave(pen: &mut Pen, top: f32, bottom: f32, last_slot: usize) {
    match pen.p.ruling {
        Ruling::Rows { columns, .. } => {
            // An object taller than the room left (a long table cell) runs past the page's last
            // row; carry on from that row, so the next line starts a new page.
            let page_slots = pen.rows.max(1) as usize * columns.max(1) as usize;
            pen.slot = last_slot.min(page_slots - 1);
            pen.enter_slot();
        }
        // A table cell's own layout: the next line starts on the next row of the cell's pitch,
        // so text under a picture keeps to the rows (the rules, on ruled paper).
        _ if pen.p.row_grid => {
            let lh = pen.p.line_height;
            pen.line_top = ((bottom / lh) - 1e-3).ceil().max(1.0) * lh - lh;
            pen.row_top = top;
            pen.row_h = bottom - top;
        }
        _ => {
            let gap = EM_UNITS * pen.p.mm_per_unit * 0.4;
            pen.line_top = bottom + gap - pen.p.line_height;
            pen.row_top = top;
            pen.row_h = bottom - top;
        }
    }
    pen.line_stroke = pen.page.strokes.len();
}

/// Stable id for the `k`-th frame line or label char of the object whose anchor id is `id`;
/// the top bit keeps it clear of document ids.
fn sub_id(id: u64, k: u64) -> u64 {
    let mut z = id ^ k.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) | 1 << 63
}

/// A ruled polyline, wavering a little (bowed and wobbly, corners kept) with handwriting on.
fn waver(p: &PageParams, pts: &[Pt], id: u64) -> Vec<Pt> {
    if !p.style.enabled || pts.len() < 2 {
        return pts.to_vec();
    }
    let mut rng = rng_for(p.style.seed, SALT_FRAME, id);
    let mut out = vec![pts[0]];
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy);
        if len < 1.0 {
            out.push(b);
            continue;
        }
        let (nx, ny) = (-dy / len, dx / len);
        let bow = (rng.unit() - 0.5) * 0.4;
        let n = (len / 4.0).ceil().max(1.0) as usize;
        for j in 1..=n {
            let t = j as f32 / n as f32;
            let off = if j == n { 0.0 } else { bow * (t * std::f32::consts::PI).sin() + (rng.unit() - 0.5) * 0.24 };
            out.push((a.0 + dx * t + nx * off, a.1 + dy * t + ny * off));
        }
    }
    out
}

/// A sub-document: chars `r` of the flow laid out alone at `mm_per_unit` × `k`, `width` mm wide
/// (∞ = no wrapping), lines `pitch` apart, no first-line indent, origin (0, 0). `r`: where the
/// chars sit in the flow (for their formats); `None` for text of our own (flowchart labels).
#[allow(clippy::too_many_arguments)]
fn sub_layout(p: &PageParams, f: &Flow, font: &(impl Glyphs + ?Sized), chars: &[char], ids: &[u64], r: Option<std::ops::Range<usize>>, styles: &[Option<CharStyle>], k: f32, width: f32, pitch: f32) -> Document {
    let sp = PageParams {
        ruling: Ruling::Free,
        page: width.is_finite().then_some(PageBox { width, height: f32::INFINITY }),
        origin: (0.0, 0.0),
        line_height: pitch,
        mm_per_unit: p.mm_per_unit * k,
        row_grid: true,
        ..p.clone()
    };
    let paras = vec![Para { align: Align::Left, first_indent: Some(0.0) }; chars.iter().filter(|&&c| c == '\n').count() + 1];
    // A table cell keeps its pictures (side-by-side figures in a Word table); no nested tables.
    let pictures: Vec<Option<&Block>> = r.as_ref().map_or(Vec::new(), |r| part(f.blocks, r.clone()).iter().map(|b| b.filter(|b| matches!(b, Block::Picture { .. }))).collect());
    let flow = match r {
        Some(r) => Flow {
            chars,
            ids,
            paras: &paras,
            joins: part(f.joins, r.clone()),
            tuning: part(f.tuning, r.clone()),
            styles,
            deform_cache: f.deform_cache,
            blocks: &pictures,
        },
        None => Flow { chars, ids, paras: &paras, styles, deform_cache: f.deform_cache, ..Flow::default() },
    };
    layout_pass(&flow, font, &sp, &[])
}

/// Copy a sub-document's page 0 into the pen: strokes moved by (dx, dy) (machine mm) and
/// tagged `first + k`; boxes and lines with char indices offset by `first`, lines moved by
/// `line_dy` (boxes and lines only when `with_text`).
fn graft(pen: &mut Pen, sub: Document, first: usize, dx: f32, dy: f32, line_dy: f32, tag: Option<usize>) {
    let base_line = pen.doc.lines.len();
    let page = pen.page_ix;
    let Some(sp) = sub.pages.into_iter().next() else { return };
    for (s, c) in sp.strokes.into_iter().zip(sp.stroke_chars.into_iter().chain(std::iter::repeat(0))) {
        pen.page.strokes.push(s.into_iter().map(|(x, y)| (x + dx, y + dy)).collect());
        pen.page.stroke_chars.push(tag.unwrap_or(first + c));
    }
    if tag.is_some() {
        return;
    }
    for pic in sub.pictures {
        pen.doc.pictures.push(PictureSlot { char_ix: pic.char_ix + first, page, x: pic.x + dx, top: pic.top + dy, ..pic });
    }
    for b in sub.boxes {
        pen.doc.boxes.push(CharBox { page, line: base_line + b.line, x0: b.x0 + dx, x1: b.x1 + dx });
    }
    for l in sub.lines {
        pen.doc.lines.push(LineInfo { page, top: l.top + line_dy, bottom: l.bottom + line_dy, start: l.start + first, end: l.end + first, right: f32::INFINITY });
    }
    for c in sub.missing {
        if !pen.doc.missing.contains(&c) {
            pen.doc.missing.push(c);
        }
    }
    pen.doc.missing_at.extend(sub.missing_at.into_iter().map(|k| k + first));
}

/// Lines `range` of a cell's sub-document, placed like [`graft`] but with line `range.start` at
/// the top (a row split across pages writes its cells in such chunks). When the range holds the
/// cell's last line, returns the caret stop after its text: (line index, machine x).
#[allow(clippy::too_many_arguments)]
fn graft_lines(pen: &mut Pen, sub: &Document, first: usize, range: std::ops::Range<usize>, dx: f32, dy: f32, line_dy: f32) -> Option<(usize, f32)> {
    let base_line = pen.doc.lines.len();
    let page = pen.page_ix;
    let n = sub.lines.len();
    // Machine y of the chunk's first line in the sub-document, lifted to the chunk's top.
    let lift = sub.lines.get(range.start).map_or(0.0, |l| l.top);
    let in_range = |line: usize| range.contains(&line);
    if let Some(sp) = sub.pages.first() {
        for (s, &c) in sp.strokes.iter().zip(sp.stroke_chars.iter().chain(std::iter::repeat(&0))) {
            if sub.boxes.get(c).is_some_and(|b| in_range(b.line)) {
                pen.page.strokes.push(s.iter().map(|&(x, y)| (x + dx, y + dy - lift)).collect());
                pen.page.stroke_chars.push(first + c);
            }
        }
    }
    for pic in &sub.pictures {
        if sub.boxes.get(pic.char_ix).is_some_and(|b| in_range(b.line)) {
            pen.doc.pictures.push(PictureSlot { char_ix: pic.char_ix + first, page, x: pic.x + dx, top: pic.top + dy - lift, ..pic.clone() });
        }
    }
    for (k, b) in sub.boxes.iter().enumerate() {
        if in_range(b.line) {
            pen.doc.boxes.push(CharBox { page, line: base_line + b.line - range.start, x0: b.x0 + dx, x1: b.x1 + dx });
            if sub.missing_at.contains(&k) {
                pen.doc.missing_at.push(first + k);
            }
        }
    }
    for l in sub.lines.iter().take(range.end).skip(range.start) {
        pen.doc.lines.push(LineInfo { page, top: l.top - lift + line_dy, bottom: l.bottom - lift + line_dy, start: l.start + first, end: l.end + first, right: f32::INFINITY });
    }
    if range.start == 0 {
        for &c in &sub.missing {
            if !pen.doc.missing.contains(&c) {
                pen.doc.missing.push(c);
            }
        }
    }
    let last = n.saturating_sub(1);
    (in_range(last) || (n == 0 && range.start == 0)).then(|| (base_line + last.saturating_sub(range.start), sub.boxes.last().map_or(dx, |b| b.x1 + dx)))
}

/// How many more table lines fit on this page (ruled: in this column), and how many a fresh one
/// holds; `None` on an unbounded page.
fn room_rows(pen: &Pen, pitch: f32) -> Option<(usize, usize)> {
    match pen.p.ruling {
        Ruling::Rows { .. } => {
            let n = pen.rows.max(1) as usize;
            Some((n - pen.slot % n, n))
        }
        _ => {
            let h = pen.p.page?.height;
            let fits = |room: f32| ((room / pitch) + 1e-3).floor().max(0.0) as usize;
            Some((fits(h - pen.line_top), fits(h).max(1)))
        }
    }
}

/// Go on at the top of the next ruled column, or of the next page.
fn next_column_or_page(pen: &mut Pen) {
    match pen.p.ruling {
        Ruling::Rows { columns, .. } => {
            let n = pen.rows.max(1) as usize;
            pen.slot = (pen.slot / n + 1) * n;
            if pen.slot >= n * columns.max(1) as usize {
                pen.new_page();
            }
        }
        _ => pen.new_page(),
    }
    pen.enter_slot();
}

/// A zero-width caret stop at machine x on line `line`.
fn marker(pen: &mut Pen, x: f32, line: usize) {
    pen.doc.boxes.push(CharBox { page: pen.page_ix, line, x0: x, x1: x });
}

/// The part of a table on one page (and ruled column): page, left x (machine mm), row edges
/// (mm down from the origin, top first).
struct Part {
    page: usize,
    x0: f32,
    ys: Vec<f32>,
}

/// Write a part's frame: one line per row edge, one per column edge from its top to its bottom,
/// onto the page it belongs to, tagged to the anchor `i`.
fn frame(pen: &mut Pen, part: &Part, xs: &[f32], i: usize, id: u64, k: &mut u64) {
    let p = pen.p;
    let oy = p.origin.1;
    let (Some(&top), Some(&bottom)) = (part.ys.first(), part.ys.last()) else { return };
    let w = xs.last().copied().unwrap_or(0.0);
    let x0 = part.x0;
    let mut lines: Vec<Vec<Pt>> = part.ys.iter().map(|&y| vec![(x0, oy - y), (x0 + w, oy - y)]).collect();
    lines.extend(xs.iter().map(|&x| vec![(x0 + x, oy - top), (x0 + x, oy - bottom)]));
    let page = if part.page == pen.page_ix { &mut pen.page } else { &mut pen.doc.pages[part.page] };
    let mut frame_lines = Vec::with_capacity(lines.len());
    for l in lines {
        *k += 1;
        let stroke = page.strokes.len();
        let (a, b) = (l[0], *l.last().unwrap_or(&l[0]));
        page.strokes.push(waver(p, &l, sub_id(id, *k)));
        page.stroke_chars.push(i);
        frame_lines.push(FrameLine { stroke, a, b });
    }
    pen.doc.table_frames.push(TableFrame { page: part.page, anchor: i, lines: frame_lines });
}

/// `framed`: draw the borders (框线); without them only the cells' text is written, in place.
fn lay_table(pen: &mut Pen, f: &Flow, font: &(impl Glyphs + ?Sized), i: usize, end: usize, cols: &[f32], framed: bool) {
    let p = pen.p;
    let (ox, oy) = p.origin;
    let pitch = pitch(pen);
    let cells = table_cells(f.chars, i, end);
    // A table's text can carry its own (smaller) run sizes than the page's default 字号. Lay
    // the cells out against the largest size they actually use, so padding, wrapping and the
    // baseline come from the text that is there rather than from an invisible default em.
    let mut max_factor = 0.0f32;
    let mut any_char = false;
    for r in &cells {
        for k in r.clone() {
            let factor = f.styles.get(k).copied().flatten().map_or(1.0, |s| s.factor());
            max_factor = max_factor.max(factor);
            any_char = true;
        }
    }
    let tscale = if any_char { max_factor.clamp(0.01, 1.0) } else { 1.0 };
    let em = EM_UNITS * p.mm_per_unit * tscale;
    let pad = em * 0.3;
    let ncols = cols.len().max(1);
    let mut widths: Vec<f32> = if cols.is_empty() { vec![40.0] } else { cols.iter().map(|w| w.max(2.0 * pad + 1.0)).collect() };
    let total: f32 = widths.iter().sum();
    if pen.line_w.is_finite() && total > pen.line_w {
        let k = pen.line_w / total;
        widths.iter_mut().for_each(|w| *w *= k);
    }
    let table_w: f32 = widths.iter().sum();
    let xs: Vec<f32> = std::iter::once(0.0)
        .chain(widths.iter().scan(0.0, |x, w| {
            *x += w;
            Some(*x)
        }))
        .collect();
    let xoff = match pen.align {
        _ if !pen.line_w.is_finite() => 0.0,
        Align::Center => ((pen.line_w - table_w) / 2.0).max(0.0),
        Align::Right => (pen.line_w - table_w).max(0.0),
        _ => 0.0,
    };

    let id = f.ids[i];
    // Each cell alone, wrapped to its column, with its format scales rebased onto the table's
    // actual text size (plain chars become an explicit scale).
    let rebase = |st: Option<CharStyle>| -> Option<CharStyle> {
        if (tscale - 1.0).abs() < f32::EPSILON {
            st
        } else {
            match st {
                Some(s) => Some(CharStyle { scale: s.scale / tscale, ..s }),
                None => Some(CharStyle { scale: 1.0 / tscale, ..Default::default() }),
            }
        }
    };
    let subs: Vec<Document> = cells
        .iter()
        .enumerate()
        .map(|(c, r)| {
            let styles: Vec<Option<CharStyle>> = (r.start..r.end).map(|k| rebase(f.styles.get(k).copied().flatten())).collect();
            sub_layout(p, f, font, &f.chars[r.clone()], &f.ids[r.clone()], Some(r.clone()), &styles, tscale, widths[c % ncols] - 2.0 * pad, pitch)
        })
        .collect();

    let voff = (pitch - em) / 2.0;
    let mut part: Option<Part> = None;
    let mut frame_k = 0u64;
    let (mut top, mut bottom, mut last_slot) = (0.0, 0.0, pen.slot);
    for r in 0..cells.len().div_ceil(ncols) {
        let row = r * ncols..((r + 1) * ncols).min(cells.len());
        // A cell's height in lines: its text lines, or more when a picture (written `voff` lower,
        // like the text) or the text below it reaches lower — a picture's line counts once but
        // spans many pitches.
        let depth = |d: &Document| {
            let pic = d.pictures.iter().map(|s| s.h - s.top + voff).fold(0.0f32, f32::max);
            let text = d.lines.iter().map(|l| -l.bottom).fold(0.0f32, f32::max);
            ((pic.max(text) / pitch) - 1e-3).ceil().max(0.0) as usize
        };
        let lines = row.clone().map(|c| subs[c].lines.len().max(depth(&subs[c])).max(1)).max().unwrap_or(1);
        if r > 0 {
            // Below the previous row.
            match p.ruling {
                Ruling::Rows { columns, .. } => {
                    pen.slot = last_slot + 1;
                    if pen.slot >= pen.rows.max(1) as usize * columns.max(1) as usize {
                        pen.new_page();
                    }
                    pen.enter_slot();
                }
                _ => pen.line_top = bottom,
            }
        }
        // A row of at most half a page moves down whole when it does not fit here. A taller one
        // (a long cell, a code block imported from Word) is written from here in chunks of whole
        // lines, one per page or column, each with its own piece of frame: moving it whole would
        // leave most of a page blank.
        let split = room_rows(pen, pitch).is_some_and(|(_, full)| lines * 2 > full);
        if !split {
            top = make_room(pen, lines as f32 * pitch, lines);
        }
        let (mut a, mut fresh) = (0, false);
        loop {
            let b = if split {
                let here = room_rows(pen, pitch).map_or(lines, |(left, _)| left);
                // No room left here: go on overleaf. On a fresh page take at least one line, so
                // a line taller than the page cannot stall the loop.
                if here == 0 && !fresh {
                    next_column_or_page(pen);
                    fresh = true;
                    continue;
                }
                (a + here.max(1)).min(lines)
            } else {
                lines
            };
            if split {
                top = match p.ruling {
                    Ruling::Rows { .. } => pen.row_top,
                    _ => pen.line_top,
                };
            }
            let x0 = ox + pen.line_x + xoff;
            if part.as_ref().is_none_or(|pt| pt.page != pen.page_ix || pt.x0 != x0) {
                if let Some(pt) = part.take()
                    && framed
                {
                    frame(pen, &pt, &xs, i, id, &mut frame_k);
                }
                part = Some(Part { page: pen.page_ix, x0, ys: vec![top] });
            }
            if r == 0 && a == 0 {
                // The anchor: a caret stop at the table's top-left corner, on a line of its own.
                marker(pen, x0, pen.doc.lines.len());
                pen.doc.lines.push(LineInfo { page: pen.page_ix, top: oy - top, bottom: oy - top, start: i, end: i, right: f32::INFINITY });
            }
            for c in row.clone() {
                let rr = cells[c].clone();
                let dx = x0 + xs[c - row.start] + pad;
                let stop = graft_lines(pen, &subs[c], rr.start, a..b, dx, oy - (top + voff), oy - top);
                // The cell break after the cell: a caret stop at its text's end.
                if let Some((line, x)) = stop
                    && rr.end < end
                {
                    marker(pen, x, line);
                }
            }
            bottom = top + (b - a) as f32 * pitch;
            if let Some(pt) = part.as_mut() {
                pt.ys.push(bottom);
            }
            last_slot = match p.ruling {
                Ruling::Rows { .. } => pen.slot + (b - a) - 1,
                _ => pen.slot,
            };
            a = b;
            if a >= lines {
                break;
            }
            next_column_or_page(pen);
            fresh = true;
        }
    }
    if let Some(pt) = part.take()
        && framed
    {
        frame(pen, &pt, &xs, i, id, &mut frame_k);
    }
    // The end marker: a caret stop after the table, on the line the '\n' after it closes.
    let x_end = ox + pen.line_x + xoff + table_w;
    leave(pen, top, bottom, last_slot);
    marker(pen, x_end, pen.doc.lines.len());
    pen.line_start = end;
    pen.cx = xoff + table_w;
    pen.align = Align::Left;
}

fn lay_diagram(pen: &mut Pen, f: &Flow, font: &(impl Glyphs + ?Sized), i: usize, source: &str) {
    let p = pen.p;
    let (ox, oy) = p.origin;
    let g = match mermaid::parse(source) {
        Ok(g) => g,
        Err(e) => {
            pen.doc.block_errors.push((i, e.to_string()));
            let x = pen.cx;
            pen.push_box(x);
            return;
        }
    };
    let id = f.ids[i];
    let em = EM_UNITS * p.mm_per_unit;
    let lh = em * 1.3;
    let label_ids = |n: usize, k: usize| (0..n).map(|j| sub_id(id, ((k as u64) << 24) | j as u64)).collect::<Vec<u64>>();
    // Labels are numbered in draw order: node labels, then edge labels.
    let texts: Vec<&str> = g.nodes.iter().map(|n| n.label.as_str()).chain(g.edges.iter().filter_map(|e| e.label.as_deref())).collect();
    let lay_label = |pen: &Pen, text: &str, k: usize, scale: f32| {
        let chars: Vec<char> = text.chars().collect();
        sub_layout(pen.p, f, font, &chars, &label_ids(chars.len(), k), None, &[], scale, f32::INFINITY, lh * scale)
    };
    let size_of = |d: &Document, scale: f32| {
        let (x0, x1) = d.boxes.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), bx| (a.min(bx.x0), b.max(bx.x1)));
        let w = if x0.is_finite() { x1 - x0 } else { 0.0 };
        (w, d.lines.len().max(1) as f32 * lh * scale - (lh - em) * scale, if x0.is_finite() { x0 } else { 0.0 })
    };
    let draw = |pen: &Pen, scale: f32| {
        let measure = |t: &str| {
            let k = texts.iter().position(|&x| x == t).unwrap_or(0);
            let (w, h, _) = size_of(&lay_label(pen, t, k, scale), scale);
            (w, h)
        };
        diagram::draw(&g, em * scale, &measure)
    };
    let avail_h = match p.ruling {
        Ruling::Rows { .. } => pen.rows.max(1) as f32 * pen.row_h,
        _ => p.page.map_or(f32::INFINITY, |b| b.height),
    };
    let mut scale = 1.0;
    let mut d = draw(pen, scale);
    let fit = (pen.line_w / d.size.0.max(1e-3)).min(avail_h / d.size.1.max(1e-3));
    if fit < 1.0 {
        scale = fit * 0.98;
        d = draw(pen, scale);
    }
    let slots = (d.size.1 / pitch(pen)).ceil().max(1.0) as usize;
    let top = make_room(pen, d.size.1, slots);
    let first_slot = pen.slot;
    let x0 = ox + pen.line_x;
    let stroke0 = pen.page.strokes.len();
    for (k, (s, w)) in d.strokes.iter().zip(&d.waver).enumerate() {
        let pts: Vec<Pt> = s.iter().map(|&(x, y)| (x0 + x, oy - (top + y))).collect();
        pen.page.strokes.push(if *w { waver(p, &pts, sub_id(id, k as u64 + 1)) } else { pts });
        pen.page.stroke_chars.push(i);
    }
    for l in &d.labels {
        let k = texts.iter().position(|&x| x == l.text).unwrap_or(0);
        let sub = lay_label(pen, &l.text, k, scale);
        let (w, h, minx) = size_of(&sub, scale);
        let dx = x0 + l.center.0 - w / 2.0 - minx;
        let dy = oy - (top + l.center.1 - h / 2.0);
        graft(pen, sub, i, dx, dy, 0.0, Some(i));
    }
    let bottom = top + d.size.1;
    let last_slot = first_slot + slots - 1;
    let align = pen.align;
    leave(pen, top, bottom, last_slot);
    // The diagram is one wide char on the line it opens: alignment shifts it like text.
    pen.line_stroke = stroke0;
    pen.align = align;
    pen.line_start = i;
    pen.cx = d.size.0;
    pen.doc.boxes.push(CharBox { page: pen.page_ix, line: pen.doc.lines.len(), x0, x1: x0 + d.size.0 });
}

/// A picture's space: Word's size, shrunk (aspect kept) to the line or cell width and a page's
/// height; whole ruled rows on ruled paper; 「图`number`」 small in its top-left corner. Its
/// paragraph's alignment places it, like a table.
fn lay_picture(pen: &mut Pen, f: &Flow, font: &(impl Glyphs + ?Sized), i: usize, (w_mm, h_mm): (f32, f32), number: u32) {
    // 「图k」 is this size of the text, inset by this many em from the corner.
    const LABEL_SCALE: f32 = 0.6;
    const LABEL_INSET_EM: f32 = 0.25;
    let p = pen.p;
    let (ox, oy) = p.origin;
    let avail_h = match p.ruling {
        Ruling::Rows { .. } => pen.rows.max(1) as f32 * pen.row_h,
        _ => p.page.map_or(f32::INFINITY, |b| b.height),
    };
    let k = (pen.line_w / w_mm.max(1e-3)).min(avail_h / h_mm.max(1e-3)).min(1.0);
    let (w, h) = (w_mm.max(1.0) * k, h_mm.max(1.0) * k);
    let slots = (h / pitch(pen) - 1e-3).ceil().max(1.0) as usize;
    let top = make_room(pen, h, slots);
    let first_slot = pen.slot;
    let xoff = match pen.align {
        _ if !pen.line_w.is_finite() => 0.0,
        Align::Center => ((pen.line_w - w) / 2.0).max(0.0),
        Align::Right => (pen.line_w - w).max(0.0),
        _ => 0.0,
    };
    let x0 = ox + pen.line_x + xoff;
    let em = EM_UNITS * p.mm_per_unit;
    let chars: Vec<char> = format!("图{number}").chars().collect();
    let id = f.ids[i];
    let ids: Vec<u64> = (0..chars.len()).map(|j| sub_id(id, j as u64 + 1)).collect();
    let label = sub_layout(pen.p, f, font, &chars, &ids, None, &[], LABEL_SCALE, f32::INFINITY, em * 1.3 * LABEL_SCALE);
    let inset = em * LABEL_INSET_EM;
    graft(pen, label, i, x0 + inset, oy - (top + inset), 0.0, Some(i));
    pen.doc.pictures.push(PictureSlot { number, char_ix: i, page: pen.page_ix, x: x0, top: oy - top, w, h });
    leave(pen, top, top + h, first_slot + slots - 1);
    // One wide char on the line it opens, already placed: no alignment shift afterwards.
    pen.line_start = i;
    pen.cx = xoff + w;
    pen.doc.boxes.push(CharBox { page: pen.page_ix, line: pen.doc.lines.len(), x0, x1: x0 + w });
    pen.align = Align::Left;
}

/// One 表格挤行 outcome for an inline-table cell.
#[derive(Debug, Clone, PartialEq)]
pub enum TableCellFix {
    /// Shrink the cell's chars in `range` by `factor` to fit the whole cell on one line.
    Shrink { range: std::ops::Range<usize>, factor: f32 },
    /// Insert a line break after the char at `at` (document index) to balance two lines.
    Balance { at: usize },
}

/// Balanced split `k` (chars in the left line) of unwrapped `flat` boxes so both sides fit `limit`,
/// minimizing their width difference. Returns `(k, width difference)`.
fn balanced_split(flat: &Document, len: usize, limit: f32) -> Option<(usize, f32)> {
    if flat.boxes.len() != len || len < 2 {
        return None;
    }
    let x0 = flat.boxes[0].x0;
    let x_end = flat.boxes[len - 1].x1;
    let split = |k: usize| (flat.boxes[k - 1].x1 - x0, x_end - flat.boxes[k].x0);
    let mut best: Option<(usize, f32)> = None;
    for k in 1..len {
        let (a, b) = split(k);
        if a <= limit && b <= limit {
            let cost = (a - b).abs();
            if best.is_none_or(|(_, c)| cost + 1e-4 < c) {
                best = Some((k, cost));
            }
        }
    }
    best
}

/// 表格挤行/均衡 (inline tables only): a cell whose two-line wrap leaves 1–2 visible chars on
/// the new line can be shrunk to one line. That is done only when every wrapped cell in its row
/// can be compressed (and selected), so the row actually becomes one line. Otherwise the cell is
/// left at its size and, if its 2-line wrap is lopsided, a newline is inserted at the balanced
/// position (ABC\\nD → AB\\nCD). A cell wrapped into 3+ lines only because an ASCII run moved
/// down (leaving a short orphan line) gets a balanced two-line break at its original size when
/// the whole cell fits two lines. Manual newlines are left alone.
pub fn adjust_table_cells(f: &Flow, font: &(impl Glyphs + ?Sized), p: &PageParams, within: std::ops::Range<usize>) -> Vec<TableCellFix> {
    const MIN_SCALE: f32 = 0.5;
    enum State {
        Fine,
        Candidate { range: std::ops::Range<usize>, factor: f32, balance: Option<usize> },
        /// 3+ natural lines from ASCII word-wrap, balanced into two lines without shrinking.
        BalanceOnly { range: std::ops::Range<usize>, at: usize },
        Blocked,
    }
    let Some(page) = p.page else { return Vec::new() };
    let line_w = match &p.ruling {
        Ruling::Free => page.width,
        Ruling::Rows { columns, column_gap, widths, .. } => {
            super::pen::column_spans(page.width, *columns, *column_gap, widths).iter().map(|&(_, w)| w).fold(0.0, f32::max)
        }
        Ruling::Grid { cols, cell, gap, .. } => (*cols).max(1) as f32 * (cell.0 + gap.0),
        // Inline tables inside template form cells have their own cell width, not the page's.
        Ruling::Table { .. } => return Vec::new(),
    };
    let pitch = p.line_height;
    let selected = |r: &std::ops::Range<usize>| within.start <= r.start && r.end <= within.end;
    let mut out = Vec::new();
    let mut i = 0;
    while i < f.chars.len() {
        let Some(Some(Block::Table { cols, .. })) = f.blocks.get(i) else {
            i += 1;
            continue;
        };
        if f.chars.get(i) != Some(&super::OBJECT) {
            i += 1;
            continue;
        }
        let is_picture = |k: usize| matches!(f.blocks.get(k), Some(Some(Block::Picture { .. })));
        let Some(end) = super::table_end(f.chars, i, is_picture) else {
            i += 1;
            continue;
        };
        let cells = table_cells(f.chars, i, end);
        // Same table geometry as `lay_table`: max run size sets the table's em / padding, and
        // over-wide columns shrink proportionally to the line.
        let mut max_factor = 0.0f32;
        let mut any_char = false;
        for r in &cells {
            for k in r.clone() {
                let factor = f.styles.get(k).copied().flatten().map_or(1.0, |s| s.factor());
                max_factor = max_factor.max(factor);
                any_char = true;
            }
        }
        let tscale = if any_char { max_factor.clamp(0.01, 1.0) } else { 1.0 };
        let em = EM_UNITS * p.mm_per_unit * tscale;
        let pad = em * 0.3;
        let ncols = cols.len().max(1);
        let mut widths: Vec<f32> = if cols.is_empty() { vec![40.0] } else { cols.iter().map(|w| w.max(2.0 * pad + 1.0)).collect() };
        let total: f32 = widths.iter().sum();
        if line_w.is_finite() && total > line_w {
            let k = line_w / total;
            widths.iter_mut().for_each(|w| *w *= k);
        }
        let rebase = |st: Option<CharStyle>| -> Option<CharStyle> {
            if (tscale - 1.0).abs() < f32::EPSILON {
                st
            } else {
                match st {
                    Some(s) => Some(CharStyle { scale: s.scale / tscale, ..s }),
                    None => Some(CharStyle { scale: 1.0 / tscale, ..Default::default() }),
                }
            }
        };
        let mut states = Vec::with_capacity(cells.len());
        for (c, r) in cells.iter().enumerate() {
            if r.is_empty() {
                states.push(State::Fine);
                continue;
            }
            let chars = &f.chars[r.clone()];
            if chars.iter().all(|ch| ch.is_whitespace()) {
                states.push(State::Fine);
                continue;
            }
            if chars.iter().any(|&ch| matches!(ch, '\n' | super::OBJECT | super::TABLE_END | super::CELL_BREAK)) {
                states.push(State::Blocked);
                continue;
            }
            let avail = widths[c % ncols] - 2.0 * pad;
            if avail <= 0.0 || avail.is_nan() {
                states.push(State::Blocked);
                continue;
            }
            let base: Vec<Option<CharStyle>> = (r.start..r.end).map(|k| rebase(f.styles.get(k).copied().flatten())).collect();
            let ids = &f.ids[r.clone()];
            let doc = sub_layout(p, f, font, chars, ids, Some(r.clone()), &base, tscale, avail, pitch);
            if doc.lines.len() <= 1 {
                states.push(State::Fine);
                continue;
            }
            if doc.lines.len() > 2 {
                let flat = sub_layout(p, f, font, chars, ids, Some(r.clone()), &base, tscale, f32::INFINITY, pitch);
                match balanced_split(&flat, chars.len(), avail) {
                    Some((k, _)) => states.push(State::BalanceOnly { range: r.clone(), at: r.start + k }),
                    None => states.push(State::Blocked),
                }
                continue;
            }
            if doc.lines.len() != 2 {
                states.push(State::Blocked);
                continue;
            }
            let second = doc.lines[1];
            let spill = chars
                .get(second.start.min(chars.len())..second.end.min(chars.len()))
                .map_or(0, |s| s.iter().filter(|c| !c.is_whitespace()).count());
            if !(1..=2).contains(&spill) {
                states.push(State::Blocked);
                continue;
            }
            let scaled = |factor: f32| -> Vec<Option<CharStyle>> {
                base.iter().map(|st| { let mut s = st.unwrap_or_default(); s.scale *= factor; Some(s) }).collect()
            };
            let fits = |factor: f32| {
                let styles = scaled(factor);
                sub_layout(p, f, font, chars, ids, Some(r.clone()), &styles, tscale, avail, pitch).lines.len() <= 1
            };
            if !fits(MIN_SCALE) {
                states.push(State::Blocked);
                continue;
            }
            let (mut lo, mut hi) = (MIN_SCALE, 1.0f32);
            for _ in 0..12 {
                let mid = (lo + hi) * 0.5;
                if fits(mid) { lo = mid } else { hi = mid }
            }
            // Balanced-break fallback: choose the split with the smallest width difference that
            // still fits both halves in the cell, and only when it beats the natural wrap.
            let mut balance = None;
            let flat = sub_layout(p, f, font, chars, ids, Some(r.clone()), &base, tscale, f32::INFINITY, pitch);
            if flat.boxes.len() == chars.len() && chars.len() >= 2 {
                let x0 = flat.boxes[0].x0;
                let x_end = flat.boxes[chars.len() - 1].x1;
                let split = |k: usize| (flat.boxes[k - 1].x1 - x0, x_end - flat.boxes[k].x0);
                let cur_k = doc.lines[0].end.min(chars.len());
                if cur_k > 0 && cur_k < chars.len() {
                    let (cp, cs) = split(cur_k);
                    let cur_cost = (cp - cs).abs();
                    if let Some((k, cost)) = balanced_split(&flat, chars.len(), avail)
                        && k != cur_k
                        && cost + 1e-3 < cur_cost
                    {
                        balance = Some(r.start + k);
                    }
                }
            }
            states.push(State::Candidate { range: r.clone(), factor: lo * 0.98, balance });
        }
        let rows = cells.len().div_ceil(ncols);
        for row in 0..rows {
            let start = row * ncols;
            let end = (start + ncols).min(cells.len());
            let wrapped = &states[start..end];
            let any = wrapped.iter().any(|s| !matches!(s, State::Fine));
            if !any {
                continue;
            }
            let all_compress = wrapped.iter().all(|s| match s {
                State::Fine => true,
                State::Candidate { range, .. } => selected(range),
                State::BalanceOnly { .. } | State::Blocked => false,
            });
            for s in wrapped {
                match s {
                    State::Fine | State::Blocked => {}
                    State::BalanceOnly { range, at } if selected(range) => {
                        out.push(TableCellFix::Balance { at: *at });
                    }
                    State::BalanceOnly { .. } => {}
                    State::Candidate { range, factor, balance } if all_compress => {
                        out.push(TableCellFix::Shrink { range: range.clone(), factor: *factor });
                    }
                    State::Candidate { range, balance, .. } if selected(range) => {
                        if let Some(at) = balance {
                            out.push(TableCellFix::Balance { at: *at });
                        }
                    }
                    State::Candidate { .. } => {}
                }
            }
        }
        i = end + 1;
    }
    out
}
