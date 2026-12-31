//! DOCX, the document format. A small OOXML writer/reader of our own (zip + quick-xml):
//!
//! - `word/document.xml`: one `w:p` per paragraph (alignment, first-line indent) with runs split
//!   where the formatting changes (`rFonts`, `sz`, `color`, `position`), so Word, WPS and
//!   LibreOffice show the text, fonts and colours. On a table form ([`write_tables`]) the
//!   cell segments go into real `w:tbl` tables (merged cells as `gridSpan` / `vMerge`).
//! - `customXml/item1.xml` (namespace [`NS`]): what Word can't hold exactly — the handwriting seed,
//!   character ids (run-length encoded), exact attributes and paragraph records, plus the text they
//!   belong to. Word keeps custom XML parts when it saves.
//!
//! Reading our own file gives back the exact document. If the text was edited elsewhere, the
//! unchanged prefix and suffix keep their ids and formatting and the changed middle gets fresh
//! ids. A foreign DOCX opens with fresh ids and no seed.

use std::io::{Cursor, Read as _, Write as _};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use penkaku_core::layout::CELL_BREAK;

use crate::model::{Align, Attrs, Block, Char, Document, OBJECT, Para, Script, TABLE_END};

/// Namespace of our custom XML part.
pub const NS: &str = "urn:penkaku:doc:1";
const MM_PER_PT: f32 = 25.4 / 72.0;
const TWIPS_PER_MM: f32 = 1440.0 / 25.4;

/// A document read from a file.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub doc: Document,
    /// Handwriting seed saved with the document (`None` for foreign files and plain text).
    pub seed: Option<u64>,
}

#[derive(Debug)]
pub enum Error {
    Zip(zip::result::ZipError),
    Xml(String),
    Io(std::io::Error),
    /// Not a Word document (no `word/document.xml`).
    NotDocx,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Zip(e) => write!(f, "zip: {e}"),
            Error::Xml(e) => write!(f, "xml: {e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::NotDocx => f.write_str("不是 Word 文档（缺少 word/document.xml）"),
        }
    }
}

impl std::error::Error for Error {}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Error::Zip(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
impl From<quick_xml::Error> for Error {
    fn from(e: quick_xml::Error) -> Self {
        Error::Xml(e.to_string())
    }
}
impl From<quick_xml::encoding::EncodingError> for Error {
    fn from(e: quick_xml::encoding::EncodingError) -> Self {
        Error::Xml(e.to_string())
    }
}
impl From<quick_xml::events::attributes::AttrError> for Error {
    fn from(e: quick_xml::events::attributes::AttrError) -> Self {
        Error::Xml(e.to_string())
    }
}

/// The custom part's payload (JSON inside `<data>`).
#[derive(Debug, Serialize, Deserialize)]
struct Extras {
    version: u32,
    seed: u64,
    /// The text the ids belong to; compared on load to detect edits made elsewhere.
    text: String,
    /// Ids as runs of consecutive values: (first id, count).
    ids: Vec<(u64, u32)>,
    styles: Vec<Attrs>,
    /// Style index per character as runs: (style, count).
    attrs: Vec<(u32, u32)>,
    paras: Vec<Para>,
}

fn rle_ids(ids: &[u64]) -> Vec<(u64, u32)> {
    let mut out: Vec<(u64, u32)> = Vec::new();
    for &id in ids {
        match out.last_mut() {
            Some((first, n)) if *first + u64::from(*n) == id => *n += 1,
            _ => out.push((id, 1)),
        }
    }
    out
}

fn rle<T: PartialEq + Copy>(v: impl IntoIterator<Item = T>) -> Vec<(T, u32)> {
    let mut out: Vec<(T, u32)> = Vec::new();
    for x in v {
        match out.last_mut() {
            Some((y, n)) if *y == x => *n += 1,
            _ => out.push((x, 1)),
        }
    }
    out
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c => o.push(c),
        }
    }
    o
}

// ---- writing ----

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="jpg" ContentType="image/jpeg"/><Default Extension="gif" ContentType="image/gif"/><Default Extension="bmp" ContentType="image/bmp"/><Default Extension="tif" ContentType="image/tiff"/><Default Extension="emf" ContentType="image/x-emf"/><Default Extension="wmf" ContentType="image/x-wmf"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/customXml/itemProps1.xml" ContentType="application/vnd.openxmlformats-officedocument.customXmlProperties+xml"/></Types>"#;

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

const DOC_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/></Relationships>"#;

/// EMU (Word's drawing unit) per mm.
const EMU_PER_MM: f32 = 36_000.0;

/// The pictures of a document as written: per anchor char, its relationship id, media file and
/// drawing id, in text order.
struct Pictures {
    by_char: std::collections::HashMap<usize, usize>,
    items: Vec<PicFile>,
}

/// One picture as written: relationship id, `media/<file>`, bytes, size (mm) and number.
struct PicFile {
    rid: String,
    file: String,
    bytes: std::sync::Arc<[u8]>,
    w: f32,
    h: f32,
    number: u32,
}

/// A picture file's extension from its bytes (falling back to the stored name's).
fn image_ext(bytes: &[u8], name: &str) -> String {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png".into(),
        [0xFF, 0xD8, ..] => "jpeg".into(),
        [b'G', b'I', b'F', ..] => "gif".into(),
        [b'B', b'M', ..] => "bmp".into(),
        _ => name.rsplit_once('.').map_or("bin".into(), |(_, e)| e.to_ascii_lowercase()),
    }
}

impl Pictures {
    fn of(doc: &Document) -> Self {
        let (mut by_char, mut items) = (std::collections::HashMap::new(), Vec::new());
        for (i, &c) in doc.chars().iter().enumerate() {
            if c != OBJECT {
                continue;
            }
            if let Some(Block::Picture { w_mm, h_mm, number, media, data }) = &doc.attrs(i).block
                && let Some(bytes) = data.0.clone()
            {
                let k = items.len() + 1;
                let file = format!("media/image{k}.{}", image_ext(&bytes, media));
                by_char.insert(i, items.len());
                items.push(PicFile { rid: format!("rIdImg{k}"), file, bytes, w: *w_mm, h: *h_mm, number: *number });
            }
        }
        Self { by_char, items }
    }

    /// `<w:r>` holding picture `k` as a Word inline image.
    fn run(&self, k: usize) -> String {
        let PicFile { rid, file, w, h, number, .. } = &self.items[k];
        let (cx, cy) = ((w * EMU_PER_MM).round() as i64, (h * EMU_PER_MM).round() as i64);
        let id = k + 1;
        let name = esc(file.trim_start_matches("media/"));
        format!(
            r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="图{number}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="{name}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
        )
    }

    /// `document.xml.rels` with a relationship per picture.
    fn rels(&self) -> String {
        let mut s = DOC_RELS.trim_end_matches("</Relationships>").to_string();
        for PicFile { rid, file, .. } in &self.items {
            s += &format!(r#"<Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{file}"/>"#);
        }
        s + "</Relationships>"
    }
}

const ITEM_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps1.xml"/></Relationships>"#;

const ITEM_PROPS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<ds:datastoreItem ds:itemID="{6C1F1E43-2B7A-4E0B-9C6E-6368697869E5}" xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml"><ds:schemaRefs><ds:schemaRef ds:uri="urn:penkaku:doc:1"/></ds:schemaRefs></ds:datastoreItem>"#;

fn run_props(a: &Attrs) -> String {
    let mut p = String::new();
    if let Some(f) = &a.font {
        let f = esc(f);
        p += &format!(r#"<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>"#);
    }
    // CT_RPr order: rFonts, b, i, strike, color, …, u, vertAlign.
    if a.title {
        p += "<w:b/>";
    }
    if a.tilt > 0 {
        p += "<w:i/>";
    }
    if a.strike {
        p += "<w:strike/>";
    }
    if let Some(c) = a.colour {
        p += &format!(r#"<w:color w:val="{:02X}{:02X}{:02X}"/>"#, c[0], c[1], c[2]);
    }
    if let Some(s) = a.size_pt {
        let hp = (s * 2.0).round().max(1.0) as i64;
        p += &format!(r#"<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>"#);
    }
    if let Some(v) = a.v_offset {
        p += &format!(r#"<w:position w:val="{}"/>"#, (v / MM_PER_PT * 2.0).round() as i64);
    }
    if a.underline {
        p += r#"<w:u w:val="single"/>"#;
    }
    match a.script {
        Script::None => {}
        Script::Super => p += r#"<w:vertAlign w:val="superscript"/>"#,
        Script::Sub => p += r#"<w:vertAlign w:val="subscript"/>"#,
    }
    if p.is_empty() { p } else { format!("<w:rPr>{p}</w:rPr>") }
}

fn para_props(p: &Para) -> String {
    let mut s = String::new();
    let jc = match p.align {
        Align::Left => None,
        Align::Center => Some("center"),
        Align::Right => Some("right"),
        Align::Justify => Some("both"),
    };
    if let Some(i) = p.first_indent {
        s += &format!(r#"<w:ind w:firstLine="{}"/>"#, (i * TWIPS_PER_MM).round() as i64);
    }
    if let Some(j) = jc {
        s += &format!(r#"<w:jc w:val="{j}"/>"#);
    }
    if s.is_empty() { s } else { format!("<w:pPr>{s}</w:pPr>") }
}

/// One table of a form page, as Word sees it: grid column widths (mm), grid rows, and the cells'
/// spans `(r0, c0, r1, c1)` (end exclusive) in writing order.
#[derive(Debug, Clone, PartialEq)]
pub struct TableShape {
    pub cols: Vec<f32>,
    pub rows: u32,
    pub cells: Vec<(u32, u32, u32, u32)>,
}

const DOC_HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#;

/// Paragraphs for chars `range` (split at `'\n'`), starting with paragraph record `para`.
/// Returns the next paragraph index. Outside a table a cell break is written as a tab (XML can't
/// hold U+001F); a picture is written as a Word inline image.
fn paragraphs_xml(x: &mut String, doc: &Document, pics: &Pictures, range: std::ops::Range<usize>, mut para: usize) -> usize {
    let chars = doc.chars();
    let picture = |i: usize| if chars[i] == OBJECT { pics.by_char.get(&i).copied() } else { None };
    let mut i = range.start;
    loop {
        *x += "<w:p>";
        *x += &para_props(&doc.paras()[para.min(doc.paras().len() - 1)]);
        // Runs up to the paragraph's end.
        while i < range.end && chars[i] != '\n' {
            if let Some(k) = picture(i) {
                *x += &pics.run(k);
                i += 1;
                continue;
            }
            let a = doc.attrs(i);
            let start = i;
            while i < range.end && chars[i] != '\n' && doc.attrs(i) == a && picture(i).is_none() {
                i += 1;
            }
            *x += "<w:r>";
            *x += &run_props(a);
            for (k, piece) in chars[start..i].split(|&c| c == '\t' || c == CELL_BREAK).enumerate() {
                if k > 0 {
                    *x += "<w:tab/>";
                }
                if !piece.is_empty() {
                    *x += &format!(r#"<w:t xml:space="preserve">{}</w:t>"#, esc(&piece.iter().collect::<String>()));
                }
            }
            *x += "</w:r>";
        }
        *x += "</w:p>";
        if i >= range.end {
            return para;
        }
        i += 1; // the '\n'
        para += 1;
    }
}

/// Opening and closing lines of a flowchart's placeholder paragraphs (Markdown style, so the
/// source stays readable and editable in Word).
const FENCE_OPEN: &str = "```mermaid";
const FENCE_CLOSE: &str = "```";

fn document_xml(doc: &Document) -> String {
    let pics = Pictures::of(doc);
    let chars = doc.chars();
    let mut x = String::from(DOC_HEAD);
    let mut start = 0;
    let mut k = 0;
    while k < chars.len() {
        let Some(block) = doc.attrs(k).block.as_ref().filter(|_| chars[k] == OBJECT) else {
            k += 1;
            continue;
        };
        let picture = |j: usize| matches!(doc.attrs(j).block, Some(Block::Picture { .. }));
        let end = match block {
            Block::Table { .. } => match penkaku_core::layout::table_end(chars, k, picture) {
                Some(e) => e,
                None => {
                    k += 1;
                    continue;
                }
            },
            Block::Diagram { .. } => k,
            // A picture is a run of its paragraph (`paragraphs_xml`).
            Block::Picture { .. } => {
                k += 1;
                continue;
            }
        };
        // The paragraphs before it (the newline that ends them starts the object's paragraph).
        if k > start {
            let to = if chars[k - 1] == '\n' { k - 1 } else { k };
            paragraphs_xml(&mut x, doc, &pics, start..to, doc.para_of(start));
        }
        match block {
            Block::Table { cols, borders } => table_xml(&mut x, doc, &pics, k, end, cols, penkaku_core::layout::table_borders(chars, k, end, *borders, picture)),
            Block::Picture { .. } => {}
            Block::Diagram { source } => {
                for line in std::iter::once(FENCE_OPEN).chain(source.lines()).chain(std::iter::once(FENCE_CLOSE)) {
                    x += &format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, esc(line));
                }
            }
        }
        start = end + 1;
        if chars.get(start) == Some(&'\n') {
            start += 1;
        }
        k = start;
    }
    // Word needs a paragraph after a table, so the tail is written even when empty.
    paragraphs_xml(&mut x, doc, &pics, start.min(chars.len())..chars.len(), doc.para_of(start.min(chars.len())));
    x += "</w:body></w:document>";
    x
}

/// An inline table (`OBJECT` at `anchor` … `TABLE_END` at `end`) as a Word table, with borders
/// only when the pen draws them (`framed`).
fn table_xml(x: &mut String, doc: &Document, pics: &Pictures, anchor: usize, end: usize, cols: &[f32], framed: bool) {
    let cells = penkaku_core::layout::table_cells(doc.chars(), anchor, end);
    *x += r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/><w:tblBorders>"#;
    let line = if framed { "single" } else { "nil" };
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        *x += &format!(r#"<w:{side} w:val="{line}" w:sz="4" w:space="0" w:color="auto"/>"#);
    }
    *x += "</w:tblBorders></w:tblPr><w:tblGrid>";
    for w in cols {
        *x += &format!(r#"<w:gridCol w:w="{}"/>"#, (w * TWIPS_PER_MM).round() as i64);
    }
    *x += "</w:tblGrid>";
    for row in cells.chunks(cols.len().max(1)) {
        *x += "<w:tr>";
        for r in row {
            *x += "<w:tc>";
            paragraphs_xml(x, doc, pics, r.clone(), doc.para_of(r.start));
            *x += "</w:tc>";
        }
        *x += "</w:tr>";
    }
    *x += "</w:tbl>";
}

/// `document.xml` of a table form: the text's cell segments fill the tables of `pages` (repeated
/// in order) until every segment is placed.
fn tables_xml(doc: &Document, pages: &[Vec<TableShape>]) -> String {
    let pics = Pictures::of(doc);
    let chars = doc.chars();
    let mut segs: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    for (i, &c) in chars.iter().enumerate() {
        if c == CELL_BREAK {
            segs.push(start..i);
            start = i + 1;
        }
    }
    segs.push(start..chars.len());
    let cells_per_copy: usize = pages.iter().flatten().map(|t| t.cells.len()).sum();
    if cells_per_copy == 0 {
        return document_xml(doc);
    }
    // Paragraph record of each segment's first paragraph.
    let para_at = |i: usize| chars[..i].iter().filter(|&&c| c == '\n').count();
    let mut x = String::from(DOC_HEAD);
    let mut seg = 0;
    'copies: for k in 0.. {
        for t in &pages[k % pages.len()] {
            if seg >= segs.len() {
                break 'copies;
            }
            x += r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/><w:tblBorders>"#;
            for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
                x += &format!(r#"<w:{side} w:val="single" w:sz="4" w:space="0" w:color="auto"/>"#);
            }
            x += "</w:tblBorders></w:tblPr><w:tblGrid>";
            for w in &t.cols {
                x += &format!(r#"<w:gridCol w:w="{}"/>"#, (w * TWIPS_PER_MM).round() as i64);
            }
            x += "</w:tblGrid>";
            // Segment of each cell, in writing order.
            let first = seg;
            seg += t.cells.len();
            for r in 0..t.rows {
                x += "<w:tr>";
                for c in 0..t.cols.len() as u32 {
                    let Some(ci) = t.cells.iter().position(|&(r0, c0, r1, c1)| r0 <= r && r < r1 && c0 == c && c < c1) else { continue };
                    let (r0, c0, r1, c1) = t.cells[ci];
                    x += "<w:tc><w:tcPr>";
                    if c1 - c0 > 1 {
                        x += &format!(r#"<w:gridSpan w:val="{}"/>"#, c1 - c0);
                    }
                    if r1 - r0 > 1 {
                        x += if r == r0 { r#"<w:vMerge w:val="restart"/>"# } else { "<w:vMerge/>" };
                    }
                    x += "</w:tcPr>";
                    match segs.get(first + ci).filter(|_| r == r0) {
                        Some(range) => {
                            paragraphs_xml(&mut x, doc, &pics, range.clone(), para_at(range.start));
                        }
                        None => x += "<w:p/>",
                    }
                    x += "</w:tc>";
                }
                x += "</w:tr>";
            }
            x += "</w:tbl>";
        }
    }
    x += "</w:body></w:document>";
    x
}

fn extras_xml(doc: &Document, seed: u64) -> String {
    // Style table local to this file: first-seen order.
    let mut styles: Vec<Attrs> = Vec::new();
    let mut ix = Vec::with_capacity(doc.len());
    for i in 0..doc.len() {
        let a = doc.attrs(i);
        let k = styles.iter().position(|s| s == a).unwrap_or_else(|| {
            styles.push(a.clone());
            styles.len() - 1
        });
        ix.push(k as u32);
    }
    let e = Extras { version: 1, seed, text: doc.text(), ids: rle_ids(doc.ids()), styles, attrs: rle(ix), paras: doc.paras().to_vec() };
    let json = serde_json::to_string(&e).expect("extras serialise");
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<penkaku xmlns="{NS}"><data>{}</data></penkaku>"#, esc(&json))
}

/// The document as DOCX bytes. Deterministic: the same document and seed give the same bytes.
pub fn write(doc: &Document, seed: u64) -> Result<Vec<u8>, Error> {
    write_tables(doc, seed, &[])
}

/// [`write`] for a table form: `pages` are the template's pages (their tables in order); the
/// cell segments are written into Word tables. Empty `pages` = plain paragraphs.
pub fn write_tables(doc: &Document, seed: u64, pages: &[Vec<TableShape>]) -> Result<Vec<u8>, Error> {
    let body = if pages.is_empty() { document_xml(doc) } else { tables_xml(doc, pages) };
    let pics = Pictures::of(doc);
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).last_modified_time(DateTime::default());
    let parts: [(&str, String); 7] = [
        ("[Content_Types].xml", CONTENT_TYPES.into()),
        ("_rels/.rels", ROOT_RELS.into()),
        ("word/document.xml", body),
        ("word/_rels/document.xml.rels", pics.rels()),
        ("customXml/item1.xml", extras_xml(doc, seed)),
        ("customXml/itemProps1.xml", ITEM_PROPS.into()),
        ("customXml/_rels/item1.xml.rels", ITEM_RELS.into()),
    ];
    for (name, body) in parts {
        z.start_file(name, opt)?;
        z.write_all(body.as_bytes())?;
    }
    // Pictures are already compressed: stored as they are.
    let stored = opt.compression_method(CompressionMethod::Stored);
    for PicFile { file, bytes, .. } in &pics.items {
        z.start_file(format!("word/{file}"), stored)?;
        z.write_all(bytes)?;
    }
    Ok(z.finish()?.into_inner())
}

// ---- reading ----

fn attr(e: &BytesStart, name: &str) -> Result<Option<String>, Error> {
    Ok(match e.try_get_attribute(name)? {
        Some(a) => Some(a.normalized_value(quick_xml::XmlVersion::Implicit1_0)?.into_owned()),
        None => None,
    })
}

fn predefined(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    })
}

/// A Word on/off property (`<w:b/>`, `<w:i w:val="0"/>`): on unless its value says off.
fn on_off(e: &BytesStart) -> Result<bool, Error> {
    Ok(!matches!(attr(e, "w:val")?.as_deref(), Some("0" | "false" | "off")))
}

/// Characters with their Word formatting, and the paragraph records.
type Parsed = (Vec<(char, Attrs)>, Vec<Para>);

/// Text, per-character formatting and paragraphs of `word/document.xml`. With `inline`, each
/// top-level Word table becomes an inline table (`OBJECT` cells `TABLE_END`, in a paragraph of
/// its own); without, every table's cells are one run of [`CELL_BREAK`]-separated segments (a
/// table form).
fn parse_document(xml: &str, inline: bool) -> Result<Parsed, Error> {
    let mut r = Reader::from_str(xml);
    let mut chars: Vec<(char, Attrs)> = Vec::new();
    let mut paras: Vec<Para> = Vec::new();
    let (mut in_ppr, mut in_rpr, mut in_t) = (false, false, false);
    let mut run = Attrs::default();
    // Tables: inside a cell; its first paragraph is still to come; it continues a vertical merge
    // (its text is skipped); cells seen so far.
    let (mut in_tc, mut tc_first_p, mut tc_skip, mut tc_seen) = (false, false, false, 0usize);
    // Inline tables: nesting depth, and the anchor of the open one.
    let (mut tbl_depth, mut tbl_anchor) = (0usize, None::<usize>);
    // The open `w:drawing`: its size (mm) and image relationship id.
    let mut drawing: Option<(f32, f32, Option<String>)> = None;
    loop {
        let ev = r.read_event()?;
        let (e, open) = match &ev {
            Event::Start(e) => (Some(e.clone()), true),
            Event::Empty(e) => (Some(e.clone()), false),
            _ => (None, false),
        };
        if let Some(e) = e {
            match e.name().as_ref() {
                b"w:tbl" if open => {
                    tbl_depth += 1;
                    if inline && tbl_depth == 1 {
                        if !paras.is_empty() {
                            chars.push(('\n', Attrs::default()));
                        }
                        paras.push(Para::default());
                        tbl_anchor = Some(chars.len());
                        chars.push((OBJECT, Attrs { block: Some(Block::Table { cols: Vec::new(), borders: None }), ..Attrs::default() }));
                        tc_seen = 0;
                    }
                }
                b"w:gridCol" if tbl_depth == 1 => {
                    if let (Some(a), Some(w)) = (tbl_anchor, attr(&e, "w:w")?.and_then(|v| v.parse::<f32>().ok()))
                        && let Some(Block::Table { cols, .. }) = chars[a].1.block.as_mut()
                    {
                        cols.push(w / TWIPS_PER_MM);
                    }
                }
                b"w:drawing" if open && !tc_skip => drawing = Some((0.0, 0.0, None)),
                b"wp:extent" if drawing.is_some() => {
                    let mm = |n: &str| -> Result<f32, Error> { Ok(attr(&e, n)?.and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) / EMU_PER_MM) };
                    let (w, h) = (mm("cx")?, mm("cy")?);
                    if let Some(d) = drawing.as_mut() {
                        (d.0, d.1) = (w, h);
                    }
                }
                b"a:blip" if drawing.is_some() => {
                    let rid = attr(&e, "r:embed")?;
                    if let Some(d) = drawing.as_mut() {
                        d.2 = d.2.take().or(rid);
                    }
                }
                b"w:tc" if open => (in_tc, tc_first_p, tc_skip) = (true, true, false),
                b"w:vMerge" if in_tc => tc_skip = attr(&e, "w:val")?.as_deref() != Some("restart"),
                b"w:p" if in_tc && tc_skip => {}
                b"w:p" if in_tc && tc_first_p => {
                    // A cell's first paragraph starts the cell's segment.
                    tc_first_p = false;
                    if tc_seen > 0 {
                        chars.push((CELL_BREAK, Attrs::default()));
                    }
                    tc_seen += 1;
                    if paras.is_empty() {
                        paras.push(Para::default());
                    }
                }
                b"w:p" => {
                    if !paras.is_empty() {
                        chars.push(('\n', Attrs::default()));
                    }
                    paras.push(Para::default());
                }
                b"w:pPr" => in_ppr = open,
                b"w:rPr" if !in_ppr => in_rpr = open,
                b"w:r" => run = Attrs::default(),
                b"w:t" => in_t = open,
                b"w:tab" if !in_ppr => chars.push(('\t', run.clone())),
                b"w:br" | b"w:cr" => {
                    chars.push(('\n', run.clone()));
                    let p = paras.last().cloned().unwrap_or_default();
                    paras.push(p);
                }
                b"w:jc" if in_ppr && !tc_skip => {
                    if let Some(p) = paras.last_mut() {
                        p.align = match attr(&e, "w:val")?.as_deref() {
                            Some("center") => Align::Center,
                            Some("right" | "end") => Align::Right,
                            Some("both" | "distribute") => Align::Justify,
                            _ => Align::Left,
                        };
                    }
                }
                b"w:ind" if in_ppr => {
                    if let (Some(p), Some(v)) = (paras.last_mut(), attr(&e, "w:firstLine")?.and_then(|v| v.parse::<f32>().ok())) {
                        p.first_indent = Some(v / TWIPS_PER_MM);
                    }
                }
                b"w:rFonts" if in_rpr => {
                    run.font = match attr(&e, "w:eastAsia")? {
                        Some(f) => Some(f),
                        None => attr(&e, "w:ascii")?,
                    };
                }
                b"w:color" if in_rpr => {
                    run.colour = attr(&e, "w:val")?.filter(|v| v.len() == 6).and_then(|v| {
                        let b = |k: usize| u8::from_str_radix(&v[k..k + 2], 16).ok();
                        Some([b(0)?, b(2)?, b(4)?])
                    });
                }
                b"w:sz" if in_rpr => run.size_pt = attr(&e, "w:val")?.and_then(|v| v.parse::<f32>().ok()).map(|hp| hp / 2.0),
                b"w:b" if in_rpr => run.title = on_off(&e)?,
                b"w:i" if in_rpr => run.tilt = i8::from(on_off(&e)?),
                b"w:strike" if in_rpr => run.strike = on_off(&e)?,
                b"w:u" if in_rpr => run.underline = !matches!(attr(&e, "w:val")?.as_deref(), Some("none")),
                b"w:vertAlign" if in_rpr => {
                    run.script = match attr(&e, "w:val")?.as_deref() {
                        Some("superscript") => Script::Super,
                        Some("subscript") => Script::Sub,
                        _ => Script::None,
                    };
                }
                b"w:position" if in_rpr => {
                    run.v_offset = attr(&e, "w:val")?.and_then(|v| v.parse::<f32>().ok()).map(|hp| hp / 2.0 * MM_PER_PT);
                }
                _ => {}
            }
            continue;
        }
        match ev {
            Event::End(e) => match e.name().as_ref() {
                b"w:tbl" => {
                    tbl_depth = tbl_depth.saturating_sub(1);
                    if tbl_depth == 0 && tbl_anchor.take().is_some() {
                        chars.push((TABLE_END, Attrs::default()));
                    }
                }
                b"w:tc" => (in_tc, tc_skip) = (false, false),
                // A picture (shapes and text boxes have no image) becomes an object char; its
                // bytes are attached once the package's relationships are read.
                b"w:drawing" => {
                    if let Some((w, h, Some(rid))) = drawing.take() {
                        let block = Block::Picture { w_mm: w, h_mm: h, number: 0, media: rid, data: Default::default() };
                        chars.push((OBJECT, Attrs { block: Some(block), ..Attrs::default() }));
                    }
                }
                b"w:pPr" => in_ppr = false,
                b"w:rPr" => in_rpr = false,
                b"w:t" => in_t = false,
                _ => {}
            },
            Event::Text(t) if in_t && !tc_skip => chars.extend(t.decode()?.chars().map(|c| (c, run.clone()))),
            Event::GeneralRef(g) if in_t && !tc_skip => {
                let c = match g.resolve_char_ref()? {
                    Some(c) => Some(c),
                    None => predefined(&g.decode()?),
                };
                chars.extend(c.map(|c| (c, run.clone())));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if paras.is_empty() {
        paras.push(Para::default());
    }
    // Empty cells at the end of a form carry nothing.
    while chars.last().is_some_and(|(c, _)| *c == CELL_BREAK) {
        chars.pop();
    }
    Ok(if inline { fences_to_diagrams(chars, paras) } else { (chars, paras) })
}

/// Paragraphs ```` ```mermaid ```` … ```` ``` ```` (as we write a flowchart) become one
/// flowchart `OBJECT` char in a paragraph of its own.
fn fences_to_diagrams(chars: Vec<(char, Attrs)>, paras: Vec<Para>) -> Parsed {
    if !chars.iter().map(|c| c.0).collect::<String>().contains(FENCE_OPEN) {
        return (chars, paras);
    }
    // Split into paragraphs (text, record).
    let mut ps: Vec<(Vec<(char, Attrs)>, Para)> = Vec::new();
    let mut cur = Vec::new();
    let mut k = 0;
    for c in chars {
        if c.0 == '\n' {
            ps.push((std::mem::take(&mut cur), paras.get(k).copied().unwrap_or_default()));
            k += 1;
        } else {
            cur.push(c);
        }
    }
    ps.push((cur, paras.get(k).copied().unwrap_or_default()));
    let text = |p: &[(char, Attrs)]| p.iter().map(|c| c.0).collect::<String>();
    let mut out: Vec<(Vec<(char, Attrs)>, Para)> = Vec::new();
    let mut i = 0;
    while i < ps.len() {
        if text(&ps[i].0).trim() == FENCE_OPEN
            && let Some(len) = ps[i + 1..].iter().position(|p| text(&p.0).trim() == FENCE_CLOSE)
        {
            let source = ps[i + 1..i + 1 + len].iter().map(|p| text(&p.0)).collect::<Vec<_>>().join("\n");
            out.push((vec![(OBJECT, Attrs { block: Some(Block::Diagram { source }), ..Attrs::default() })], ps[i].1));
            i += len + 2;
            continue;
        }
        out.push(ps[i].clone());
        i += 1;
    }
    let n = out.len();
    let mut chars = Vec::new();
    let mut paras = Vec::with_capacity(n);
    for (i, (p, rec)) in out.into_iter().enumerate() {
        chars.extend(p);
        paras.push(rec);
        if i + 1 < n {
            chars.push(('\n', Attrs::default()));
        }
    }
    (chars, paras)
}

/// Our extras, from whichever `customXml/item*.xml` carries [`NS`] (Word may renumber them).
fn find_extras(zip: &mut ZipArchive<Cursor<&[u8]>>) -> Option<Extras> {
    let names: Vec<String> = zip.file_names().filter_map(|n| n.ok()).filter(|n| n.starts_with("customXml/item") && !n.contains("Props")).map(|n| n.into_owned()).collect();
    for n in names {
        let mut s = String::new();
        if zip.by_name(&n).ok()?.read_to_string(&mut s).is_err() || !s.contains(NS) {
            continue;
        }
        let mut r = Reader::from_str(&s);
        let mut in_data = false;
        let mut json = String::new();
        loop {
            match r.read_event() {
                Ok(Event::Start(e)) if e.local_name().as_ref() == b"data" => in_data = true,
                Ok(Event::End(e)) if e.local_name().as_ref() == b"data" => break,
                Ok(Event::Text(t)) if in_data => json += &t.decode().ok()?,
                Ok(Event::GeneralRef(g)) if in_data => json.push(g.resolve_char_ref().ok().flatten().or_else(|| predefined(&g.decode().ok()?))?),
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if let Ok(e) = serde_json::from_str::<Extras>(&json) {
            return Some(e);
        }
    }
    None
}

/// Rebuild with our extras: exact when the text is unchanged; otherwise the common prefix and
/// suffix keep their ids and formatting, the middle gets fresh ids and Word's formatting.
fn merge(parsed: Vec<(char, Attrs)>, paras: Vec<Para>, ex: &Extras) -> Option<Document> {
    let ids: Vec<u64> = ex.ids.iter().flat_map(|&(f, n)| (0..u64::from(n)).map(move |k| f + k)).collect();
    let styles: Vec<usize> = ex.attrs.iter().flat_map(|&(s, n)| std::iter::repeat_n(s as usize, n as usize)).collect();
    let old: Vec<char> = ex.text.chars().collect();
    if ids.len() != old.len() || styles.len() != old.len() || styles.iter().any(|&s| s >= ex.styles.len()) {
        return None;
    }
    let new: Vec<char> = parsed.iter().map(|(c, _)| *c).collect();
    // Word holds a cell break as a tab (or a table cell) and drops empty cells at the end.
    let key = |v: &[char]| {
        let mut k: Vec<char> = v.iter().map(|&c| if c == CELL_BREAK { '\t' } else { c }).collect();
        while k.last() == Some(&'\t') {
            k.pop();
        }
        k
    };
    if new != old && key(&new) == key(&old) {
        let chars = old.iter().enumerate().map(|(j, &ch)| Char { ch, id: ids[j], attrs: ex.styles[styles[j]].clone() }).collect();
        return Document::from_loaded(chars, ex.paras.clone());
    }
    let exact = new == old;
    let pre = new.iter().zip(&old).take_while(|(a, b)| a == b).count();
    let max_suf = new.len().min(old.len()) - pre;
    let suf = new.iter().rev().zip(old.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
    let mut next = ids.iter().max().map_or(0, |m| m + 1);
    let chars = parsed
        .into_iter()
        .enumerate()
        .map(|(i, (ch, a))| {
            let from_old = if i < pre {
                Some(i)
            } else if i >= new.len() - suf {
                Some(old.len() - (new.len() - i))
            } else {
                None
            };
            match from_old {
                Some(j) => Char { ch, id: ids[j], attrs: ex.styles[styles[j]].clone() },
                None => {
                    next += 1;
                    Char { ch, id: next - 1, attrs: a }
                }
            }
        })
        .collect();
    let paras = if exact && ex.paras.len() == paras.len() { ex.paras.clone() } else { paras };
    Document::from_loaded(chars, paras)
}

/// The package path of each relationship target of `word/document.xml` (`rId7` →
/// `word/media/image1.png`).
fn relationships(zip: &mut ZipArchive<Cursor<&[u8]>>) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut s = String::new();
    if zip.by_name("word/_rels/document.xml.rels").ok().and_then(|mut f| f.read_to_string(&mut s).ok()).is_none() {
        return out;
    }
    let mut r = Reader::from_str(&s);
    while let Ok(ev) = r.read_event() {
        match ev {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"Relationship" => {
                let get = |n: &str| attr(&e, n).ok().flatten();
                if get("TargetMode").as_deref() == Some("External") {
                    continue;
                }
                if let (Some(id), Some(t)) = (get("Id"), get("Target")) {
                    let path = match t.strip_prefix('/') {
                        Some(abs) => abs.to_string(),
                        None => format!("word/{}", t.trim_start_matches("./")),
                    };
                    out.insert(id, path);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

/// Give each picture its image bytes: `media` is a relationship id (a Word file) or, in a file
/// we wrote, the image's name under `word/media/`. Pictures read from Word are numbered 1, 2, …
/// in text order; numbers we saved are kept.
fn attach_pictures(zip: &mut ZipArchive<Cursor<&[u8]>>, doc: &mut Document) {
    let pictures: Vec<usize> = (0..doc.len()).filter(|&i| doc.chars()[i] == OBJECT && matches!(doc.attrs(i).block, Some(Block::Picture { .. }))).collect();
    if pictures.is_empty() {
        return;
    }
    let rels = relationships(zip);
    for (n, i) in pictures.into_iter().enumerate() {
        let mut a = doc.attrs(i).clone();
        let Some(Block::Picture { w_mm, h_mm, number, media, data }) = a.block.as_mut() else { continue };
        // A Word relationship id; a name under word/media; or, in a file we wrote, the n-th
        // picture's own relationship (`Pictures::of` numbers them in text order).
        let candidates = [rels.get(media.as_str()).cloned(), Some(format!("word/media/{media}")), rels.get(&format!("rIdImg{}", n + 1)).cloned()];
        let mut bytes = Vec::new();
        if let Some(path) = candidates.into_iter().flatten().find(|p| {
            bytes.clear();
            zip.by_name(p).ok().and_then(|mut f| f.read_to_end(&mut bytes).ok()).is_some()
        }) {
            *data = penkaku_core::layout::ImageData::new(bytes);
            *media = path.rsplit('/').next().unwrap_or(&path).to_string();
        }
        // The image's own shape: Word's width, the height its pixels give (a picture stretched
        // in Word, or an extent rounded off, would print distorted).
        if let Some((pw, ph)) = data.pixel_size() {
            *h_mm = *w_mm * ph as f32 / pw as f32;
        }
        if *number == 0 {
            *number = n as u32 + 1;
        }
        doc.apply(crate::model::Command::SetAttrs { at: i, attrs: vec![a] });
    }
}

/// Read DOCX bytes.
pub fn read(bytes: &[u8]) -> Result<Loaded, Error> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let mut xml = String::new();
    match zip.by_name("word/document.xml") {
        Ok(mut f) => f.read_to_string(&mut xml)?,
        Err(_) => return Err(Error::NotDocx),
    };
    let extras = find_extras(&mut zip);
    // Our table forms keep their cells as one run of segments; everything else reads Word
    // tables as inline tables.
    let form = extras.as_ref().is_some_and(|ex| ex.text.contains(CELL_BREAK) && !ex.text.contains(TABLE_END));
    let (parsed, paras) = parse_document(&xml, !form)?;
    if let Some(ex) = extras
        && let Some(mut doc) = merge(parsed.clone(), paras.clone(), &ex)
    {
        attach_pictures(&mut zip, &mut doc);
        return Ok(Loaded { doc, seed: Some(ex.seed) });
    }
    // A foreign Word file describes headings with point sizes (w:sz) on top of bold. A pen
    // writes at the page's 字号 and 标题 already scales itself; keeping Word's per-run point
    // sizes would make headings larger by an arbitrary factor and survive 标题 being turned
    // off (the size lives in a different attribute). Our own documents keep their sizes in
    // the extras part above; foreign runs take the page's uniform size.
    let chars = parsed
        .into_iter()
        .enumerate()
        .map(|(i, (ch, mut attrs))| {
            attrs.size_pt = None;
            Char { ch, id: i as u64, attrs }
        })
        .collect();
    let mut doc = Document::from_loaded(chars, paras).ok_or_else(|| Error::Xml("inconsistent paragraphs".into()))?;
    attach_pictures(&mut zip, &mut doc);
    Ok(Loaded { doc, seed: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Command;

    fn sample() -> Document {
        let mut d = Document::from_text("你好，PenKaku！\n第二段\t制表 & <符号>\n");
        let red = Attrs { colour: Some([200, 0, 0]), size_pt: Some(14.5), font: Some("楷体".into()), v_offset: Some(-0.7), tilt: 1, underline: true, strike: true, script: Script::Super, title: true, ..Attrs::default() };
        d.apply(Command::SetAttrs { at: 0, attrs: vec![red; 2] });
        // 左倾斜 and 下标 on "，".
        let left = Attrs { tilt: -1, script: Script::Sub, ..Attrs::default() };
        d.apply(Command::SetAttrs { at: 2, attrs: vec![left] });
        // 合并内容 on "Pe" (custom part only).
        let joined = Attrs { combine_next: true, ..Attrs::default() };
        d.apply(Command::SetAttrs { at: 3, attrs: vec![joined] });
        d.apply(Command::SetParas { first: 1, paras: vec![Para { align: Align::Center, first_indent: Some(16.25) }] });
        // Ids no longer 0..n.
        let x = d.new_chars("啊", &Attrs::default());
        d.apply(d.splice_cmd(1..1, x));
        d
    }

    #[test]
    fn round_trip_is_exact_and_deterministic() {
        let d = sample();
        let bytes = write(&d, 42).unwrap();
        assert_eq!(bytes, write(&d, 42).unwrap(), "same input, same bytes");
        let l = read(&bytes).unwrap();
        assert!(l.doc.same_content(&d), "{:?}", l.doc.text());
        assert_eq!(l.seed, Some(42));
    }

    #[test]
    fn word_view_has_text_runs_and_paragraphs() {
        let xml = document_xml(&sample());
        assert_eq!(xml.matches("<w:p>").count(), 3);
        assert!(xml.contains(r#"<w:rFonts w:ascii="楷体""#));
        assert!(xml.contains(r#"<w:color w:val="C80000"/>"#));
        assert!(xml.contains(r#"<w:sz w:val="29"/>"#));
        assert!(xml.contains(r#"<w:jc w:val="center"/>"#));
        assert!(xml.contains("<w:tab/>"));
        assert!(xml.contains("&amp; &lt;符号&gt;"));
        // Without the extras, Word's view alone gives the same text and close formatting.
        let (chars, paras) = parse_document(&xml, true).unwrap();
        assert_eq!(chars.iter().map(|c| c.0).collect::<String>(), sample().text());
        assert_eq!(chars[0].1.colour, Some([200, 0, 0]));
        assert_eq!(chars[0].1.size_pt, Some(14.5));
        assert!((chars[0].1.v_offset.unwrap() + 0.7).abs() < 0.2);
        let a = &chars[0].1;
        assert_eq!((a.tilt, a.underline, a.strike, a.script, a.title), (1, true, true, Script::Super, true));
        // Word has no left tilt: only the custom part keeps it.
        assert_eq!((chars[3].1.tilt, chars[3].1.script), (0, Script::Sub)); // "啊" went in at 1
        assert!(xml.contains("<w:b/><w:i/><w:strike/>"));
        assert!(xml.contains(r#"<w:u w:val="single"/><w:vertAlign w:val="superscript"/>"#));
        assert_eq!(paras[1].align, Align::Center);
        assert!((paras[1].first_indent.unwrap() - 16.25).abs() < 0.02);
    }

    #[test]
    fn edits_made_elsewhere_keep_the_untouched_ids() {
        let d = sample();
        let ex = Extras { version: 1, seed: 7, text: d.text(), ids: rle_ids(d.ids()), styles: vec![Attrs::default()], attrs: vec![(0, d.len() as u32)], paras: d.paras().to_vec() };
        // Word user replaced "PenKaku" with "XY".
        let new_text = d.text().replace("PenKaku", "XY");
        let parsed: Vec<(char, Attrs)> = new_text.chars().map(|c| (c, Attrs::default())).collect();
        let m = merge(parsed, d.paras().to_vec(), &ex).unwrap();
        assert_eq!(m.text(), new_text);
        let pre = d.text().chars().position(|c| c == 'P').unwrap();
        assert_eq!(&m.ids()[..pre], &d.ids()[..pre]);
        assert_eq!(m.ids()[m.len() - 1], d.ids()[d.len() - 1]);
        assert!(m.ids()[pre] > *d.ids().iter().max().unwrap(), "changed span gets fresh ids");
        assert!(m.is_consistent());
    }

    #[test]
    fn foreign_docx_opens_with_fresh_ids() {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
        z.write_all(
            br#"<w:document xmlns:w="x"><w:body><w:p><w:pPr><w:jc w:val="right"/><w:rPr><w:b/></w:rPr></w:pPr><w:r><w:t>A&#x4E2D;</w:t><w:br/><w:t>B</w:t></w:r></w:p><w:p/></w:body></w:document>"#,
        )
        .unwrap();
        let bytes = z.finish().unwrap().into_inner();
        let l = read(&bytes).unwrap();
        assert_eq!(l.doc.text(), "A中\nB\n");
        assert_eq!(l.doc.ids(), &[0, 1, 2, 3, 4]);
        assert_eq!(l.seed, None);
        assert_eq!(l.doc.paras().iter().map(|p| p.align).collect::<Vec<_>>(), vec![Align::Right, Align::Right, Align::Left]);
    }

    #[test]
    fn foreign_word_heading_sizes_do_not_survive_as_run_sizes() {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
        z.write_all(
            br#"<w:document xmlns:w="x"><w:body><w:p><w:rPr><w:b/><w:sz w:val="32"/></w:rPr><w:r><w:rPr><w:b/><w:sz w:val="32"/></w:rPr><w:t>H</w:t></w:r></w:p><w:p><w:r><w:rPr><w:sz w:val="21"/></w:rPr><w:t>b</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        let bytes = z.finish().unwrap().into_inner();
        let mut d = crate::EditDoc::from_document(read(&bytes).unwrap().doc);
        assert!(d.document().attrs(0).title);
        assert_eq!((d.document().attrs(0).size_pt, d.document().attrs(2).size_pt), (None, None));
        // Selecting all, 设为标题 then cancelling 标题 leaves one body size for the whole text.
        d.select_range(0..3);
        d.toggle_attr(|a| a.title, |a, on| a.title = on);
        d.toggle_attr(|a| a.title, |a, on| a.title = on);
        assert!((0..3).all(|i| { let a = d.document().attrs(i); !a.title && a.size_pt.is_none() }));
    }

    #[test]
    fn empty_document_round_trips() {
        let d = Document::default();
        let l = read(&write(&d, 1).unwrap()).unwrap();
        assert!(l.doc.same_content(&d));
    }

    #[test]
    fn not_a_docx() {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("a.txt", SimpleFileOptions::default()).unwrap();
        let bytes = z.finish().unwrap().into_inner();
        assert!(matches!(read(&bytes), Err(Error::NotDocx)));
    }

    /// 2×2 grid; the left column is one merged cell (rows 0..2): three cells.
    fn merged_shape() -> Vec<Vec<TableShape>> {
        vec![vec![TableShape { cols: vec![30.0, 40.0], rows: 2, cells: vec![(0, 0, 2, 1), (0, 1, 1, 2), (1, 1, 2, 2)] }]]
    }

    #[test]
    fn table_forms_write_word_tables_and_round_trip() {
        let b = CELL_BREAK;
        // Two copies of the page: 3 cells + 2 cells, the last one empty-ended.
        let d = Document::from_text(&format!("姓名{b}张三\n李四{b}12{b}A{b}B{b}"));
        let shapes = merged_shape();
        let xml = tables_xml(&d, &shapes);
        assert!(!xml.contains(b), "U+001F is not XML");
        assert_eq!(xml.matches("<w:tbl>").count(), 2);
        assert_eq!(xml.matches(r#"<w:vMerge w:val="restart"/>"#).count(), 2);
        assert_eq!(xml.matches("<w:vMerge/>").count(), 2);
        assert!(xml.contains(r#"<w:gridCol w:w="1701"/>"#));
        let bytes = write_tables(&d, 9, &shapes).unwrap();
        let l = read(&bytes).unwrap();
        assert!(l.doc.same_content(&d), "{:?}", l.doc.text());
        // Word's view alone: cells become cell breaks, the merge continuation is skipped and the
        // empty cells at the end are dropped.
        let (chars, paras) = parse_document(&xml, false).unwrap();
        assert_eq!(chars.iter().map(|c| c.0).collect::<String>(), format!("姓名{b}张三\n李四{b}12{b}A{b}B"));
        assert_eq!(paras.len(), 2);
        // Read as inline tables (a foreign file), then flattened for a table form: the same.
        let (chars, paras) = parse_document(&xml, true).unwrap();
        let chars = chars.into_iter().enumerate().map(|(i, (ch, attrs))| Char { ch, id: i as u64, attrs }).collect();
        let flat = Document::from_loaded(chars, paras).unwrap().flatten_tables().unwrap();
        assert_eq!(flat.text(), format!("姓名{b}张三\n李四{b}12{b}A{b}B"));
        assert_eq!(flat.paras().len(), 2);
    }

    /// `a` ¶ table [x | y] [z | ·] ¶ flowchart ¶ `b`.
    fn with_objects() -> Document {
        let mut e = crate::EditDoc::from_text("a\nb");
        e.move_to(1, false);
        e.insert_table(2, 2, 60.0);
        for t in ["x", "y", "z"] {
            e.insert(t);
            e.next_inline_cell();
        }
        let end = e.table_at(e.caret()).unwrap().end;
        e.move_to(end + 1, false);
        e.insert_diagram("graph TD\nA[开始] --> B{好?}");
        e.document().clone()
    }

    #[test]
    fn inline_tables_and_flowcharts_round_trip_and_show_in_word() {
        let d = with_objects();
        assert_eq!(d.text().chars().filter(|&c| c == OBJECT).count(), 2);
        let xml = document_xml(&d);
        assert_eq!(xml.matches("<w:tbl>").count(), 1);
        assert_eq!(xml.matches("<w:tc>").count(), 4);
        assert!(xml.contains(r#"<w:gridCol w:w="1701"/>"#));
        assert!(xml.contains("```mermaid") && xml.contains("A[开始] --&gt; B{好?}"));
        assert!(!xml.contains(OBJECT) && !xml.contains(TABLE_END) && !xml.contains(CELL_BREAK));
        let l = read(&write(&d, 4).unwrap()).unwrap();
        assert!(l.doc.same_content(&d), "{:?}", l.doc.text());
        // Word's view alone gives the same objects back.
        let (chars, paras) = parse_document(&xml, true).unwrap();
        let chars: Vec<Char> = chars.into_iter().enumerate().map(|(i, (ch, attrs))| Char { ch, id: i as u64, attrs }).collect();
        let w = Document::from_loaded(chars, paras).unwrap();
        assert_eq!(w.text(), d.text());
        let blocks = |d: &Document| (0..d.len()).filter_map(|i| d.attrs(i).block.clone()).collect::<Vec<_>>();
        assert_eq!(blocks(&w).len(), 2);
        match &blocks(&w)[0] {
            Block::Table { cols, .. } => assert!(cols.iter().all(|c| (c - 30.0).abs() < 0.05)),
            b => panic!("{b:?}"),
        }
        assert_eq!(blocks(&w)[1], Block::Diagram { source: "graph TD\nA[开始] --> B{好?}".into() });
    }

    #[test]
    fn table_borders_choice_round_trips_and_shows_in_word() {
        let mut e = crate::EditDoc::from_text("a\nb");
        e.move_to(1, false);
        e.insert_table(1, 2, 60.0);
        let border = |xml: &str| xml.contains(r#"<w:top w:val="single""#);
        assert!(border(&document_xml(e.document())), "a text table is framed by default");
        assert!(e.toggle_table_borders());
        let d = e.document().clone();
        assert!(document_xml(&d).contains(r#"<w:top w:val="nil""#));
        let l = read(&write(&d, 4).unwrap()).unwrap();
        assert!(l.doc.same_content(&d));
        let anchor = d.text().chars().position(|c| c == OBJECT).unwrap();
        assert!(matches!(l.doc.attrs(anchor).block, Some(Block::Table { borders: Some(false), .. })));
    }

    #[test]
    fn foreign_word_tables_open_as_inline_tables() {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
        z.write_all(
            br#"<w:document xmlns:w="x"><w:body><w:p><w:r><w:t>T</w:t></w:r></w:p><w:tbl><w:tblGrid><w:gridCol w:w="1440"/><w:gridCol w:w="2880"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p><w:r><w:t>E</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        let l = read(&z.finish().unwrap().into_inner()).unwrap();
        assert_eq!(l.doc.text(), format!("T\n{OBJECT}1\n2{CELL_BREAK}{TABLE_END}\nE"));
        assert!(l.doc.is_consistent());
        match &l.doc.attrs(2).block {
            Some(Block::Table { cols, .. }) => assert_eq!(cols.iter().map(|c| c.round()).collect::<Vec<_>>(), vec![25.0, 51.0]),
            b => panic!("{b:?}"),
        }
    }

    /// A JPEG header: SOF0, 4 × 3 px, 3 components.
    const PHOTO_4X3: [u8; 12] = [0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8, 0, 3, 0, 4, 3];

    /// A Word file: "图如下" ¶ a 50.8 × 25.4 mm PNG ¶ a table whose cell holds a 4 × 3 px JPEG
    /// stretched in Word to a 25.4 mm square.
    fn word_with_pictures() -> Vec<u8> {
        let drawing = |rid: &str, cx: u32, cy: u32| {
            format!(r#"<w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="{cy}"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="{rid}"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#)
        };
        let doc = format!(
            r#"<w:document xmlns:w="x" xmlns:wp="y" xmlns:a="z" xmlns:pic="p" xmlns:r="r"><w:body><w:p><w:r><w:t>图如下</w:t></w:r></w:p><w:p>{}</w:p><w:tbl><w:tblGrid><w:gridCol w:w="2880"/></w:tblGrid><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl><w:p/></w:body></w:document>"#,
            drawing("rId5", 1_828_800, 914_400),
            drawing("rId6", 914_400, 914_400)
        );
        let rels = r#"<Relationships xmlns="x"><Relationship Id="rId5" Type="image" Target="media/image1.png"/><Relationship Id="rId6" Type="image" Target="/word/media/photo.jpg"/></Relationships>"#;
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in [("word/document.xml", doc.as_bytes()), ("word/_rels/document.xml.rels", rels.as_bytes()), ("word/media/image1.png", &[0x89, b'P', b'N', b'G', 1, 2][..]), ("word/media/photo.jpg", &PHOTO_4X3[..])] {
            z.start_file(name, SimpleFileOptions::default()).unwrap();
            z.write_all(body).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn pictures_of(d: &Document) -> Vec<(usize, f32, f32, u32, String, Vec<u8>)> {
        (0..d.len())
            .filter_map(|i| match &d.attrs(i).block {
                Some(Block::Picture { w_mm, h_mm, number, media, data }) => Some((i, w_mm.round(), h_mm.round(), *number, media.clone(), data.bytes().unwrap_or_default().to_vec())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn word_pictures_open_as_numbered_picture_objects() {
        let l = read(&word_with_pictures()).unwrap();
        assert!(l.doc.is_consistent());
        let p = pictures_of(&l.doc);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].1, p[0].2, p[0].3, p[0].4.as_str()), (51.0, 25.0, 1, "image1.png"));
        assert_eq!(p[0].5, vec![0x89, b'P', b'N', b'G', 1, 2]);
        // The stretched JPEG gets its own 4:3 shape back: 25.4 mm wide, 19.05 mm tall.
        assert_eq!((p[1].1, p[1].2, p[1].3, p[1].4.as_str()), (25.0, 19.0, 2, "photo.jpg"));
        // The second sits in the table's only cell.
        let t = l.doc.text();
        assert_eq!(t, format!("图如下\n{OBJECT}\n{OBJECT}{OBJECT}{TABLE_END}\n"));
        assert_eq!(p[1].0, 7);
    }

    #[test]
    fn pictures_survive_saving_and_show_in_word() {
        let d = read(&word_with_pictures()).unwrap().doc;
        let bytes = write(&d, 3).unwrap();
        // Word's view: two inline images with their media and relationships.
        let mut z = ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
        let mut xml = String::new();
        z.by_name("word/document.xml").unwrap().read_to_string(&mut xml).unwrap();
        assert_eq!(xml.matches("<wp:inline").count(), 2);
        assert!(xml.contains(r#"<wp:extent cx="1828800" cy="914400"/>"#));
        assert!(z.by_name("word/media/image1.png").is_ok() && z.by_name("word/media/image2.jpeg").is_ok());
        let mut rels = String::new();
        z.by_name("word/_rels/document.xml.rels").unwrap().read_to_string(&mut rels).unwrap();
        assert!(rels.contains(r#"Id="rIdImg2""#) && rels.contains("media/image2.jpeg"));
        // Ours back: same text, numbers, sizes and bytes.
        let back = read(&bytes).unwrap().doc;
        assert!(back.same_content(&d) || back.text() == d.text());
        let (a, b) = (pictures_of(&back), pictures_of(&d));
        assert_eq!(a.iter().map(|p| (p.0, p.1, p.2, p.3, p.5.clone())).collect::<Vec<_>>(), b.iter().map(|p| (p.0, p.1, p.2, p.3, p.5.clone())).collect::<Vec<_>>());
    }

    #[test]
    fn cell_breaks_outside_tables_stay_valid_xml() {
        let b = CELL_BREAK;
        let d = Document::from_text(&format!("a{b}b"));
        let xml = document_xml(&d);
        assert!(!xml.contains(b) && xml.contains("<w:tab/>"));
        assert!(read(&write(&d, 1).unwrap()).unwrap().doc.same_content(&d));
    }
}
