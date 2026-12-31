//! 查找 / 替换: matches in the text with Word's options 区分大小写 and 全角半角等同 (ASCII and
//! its fullwidth forms, the ideographic space and the space, count as equal). Matches never
//! overlap and are found left to right.

use std::ops::Range;

use penkaku_core::layout::ArrowSpan;

use crate::EditDoc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FindOpts {
    /// 区分大小写.
    pub match_case: bool,
    /// 全角半角等同.
    pub fold_width: bool,
}

/// `c` as compared under `o`.
fn fold(c: char, o: FindOpts) -> char {
    let c = if o.fold_width {
        match c as u32 {
            0x3000 => ' ',
            u @ 0xFF01..=0xFF5E => char::from_u32(u - 0xFF01 + 0x21).unwrap_or(c),
            _ => c,
        }
    } else {
        c
    };
    if o.match_case {
        return c;
    }
    let mut low = c.to_lowercase();
    match (low.next(), low.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Every match of `needle` in `hay`, left to right, never overlapping.
pub fn find_in(hay: &[char], needle: &str, o: FindOpts) -> Vec<Range<usize>> {
    let pat: Vec<char> = needle.chars().map(|c| fold(c, o)).collect();
    if pat.is_empty() || pat.len() > hay.len() {
        return Vec::new();
    }
    let text: Vec<char> = hay.iter().map(|&c| fold(c, o)).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + pat.len() <= text.len() {
        if text[i..i + pat.len()] == pat[..] {
            out.push(i..i + pat.len());
            i += pat.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Chinese side of a 中英/中数 gap: Han ideographs and CJK / fullwidth punctuation.
fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3001..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65 | 0x20000..=0x3FFFF)
}

/// Spaces a 一键消除 removes: ASCII, no-break and ideographic spaces and tabs.
fn is_gap(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{00A0}' | '\u{3000}')
}

/// Every run of spaces inside `within` that sits between a Chinese char and an ASCII letter or
/// digit (either order, on one line), left to right. Spaces between two Latin words stay.
pub fn cjk_latin_spaces(hay: &[char], within: Range<usize>) -> Vec<Range<usize>> {
    let latin = |c: char| c.is_ascii_alphanumeric();
    gap_runs(hay, within, |l, r| (is_cjk(l) && latin(r)) || (latin(l) && is_cjk(r)))
}

/// Chinese / fullwidth punctuation, quotes, dashes and the ellipsis.
fn is_wide_punct(c: char) -> bool {
    matches!(c as u32, 0x3001..=0x303F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65 | 0x2010..=0x2027 | 0x00B7)
}

/// Every run of spaces inside `within` between punctuation and text (on one line). Around
/// Chinese punctuation every space goes. ASCII punctuation keeps English spacing: a space before
/// `, . ; : ! ? ) ] }` or after `( [ {` goes; the space after a closing mark (or before an
/// opening one) goes only when the text on the other side is Chinese.
pub fn punct_spaces(hay: &[char], within: Range<usize>) -> Vec<Range<usize>> {
    let closing = |c: char| matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}');
    let opening = |c: char| matches!(c, '(' | '[' | '{');
    gap_runs(hay, within, |l, r| {
        is_wide_punct(l) || is_wide_punct(r) || closing(r) || opening(l) || (closing(l) && is_cjk(r)) || (is_cjk(l) && opening(r))
    })
}

/// Arrows and the operators a hand writes without spaces around them.
fn is_operator(c: char) -> bool {
    matches!(c, '=' | '+' | '<' | '>' | '→' | '←' | '↔' | '⇒' | '⇐' | '⇔' | '⟶' | '⟵' | '⟷' | '⟹' | '⟸' | '⟺')
}

/// Every run of spaces inside `within` (on one line) next to an operator or arrow: `21H -> 20H`,
/// `a = b + c`, `<---- x`, `x ----> y`. A lone `-` stays spaced (it may be a minus or a dash).
pub fn operator_spaces(hay: &[char], within: Range<usize>) -> Vec<Range<usize>> {
    gap_runs_at(hay, within, |before, rest| {
        let (l, r) = (before[before.len() - 1], rest[0]);
        is_operator(l) || is_operator(r) || left_arrow_shaft(before) || right_arrow_shaft(rest)
    })
}

/// Whether the dash run ending at the end of `before` is the shaft of a left arrow (`<---`).
fn left_arrow_shaft(before: &[char]) -> bool {
    let mut j = before.len();
    if j == 0 || before[j - 1] != '-' {
        return false;
    }
    while j > 0 && before[j - 1] == '-' {
        j -= 1;
    }
    j > 0 && before[j - 1] == '<'
}

/// Whether the dash run starting at `rest` is the shaft of a right arrow (`--->`).
fn right_arrow_shaft(rest: &[char]) -> bool {
    let mut j = 0;
    while j < rest.len() && rest[j] == '-' {
        j += 1;
    }
    j > 0 && rest.get(j) == Some(&'>')
}

/// An ASCII arrow at `i` (inside `end`): `<` / `>` heads and a shaft of one or more `-` or `=`
/// characters, e.g. `<-`, `<----`, `-->`, `----->`, `<=>`, `<===>`. A shaft of 3+ characters
/// becomes the corresponding long arrow (`⟵ ⟶ ⟷ ⟸ ⟹ ⟺`), 1–2 the short one (`← → ↔ ⇐ ⇒ ⇔`).
/// Returns its length and the arrow it becomes.
fn ascii_arrow_at(hay: &[char], i: usize, end: usize) -> Option<(usize, char, ArrowSpan)> {
    let at = |k: usize| (k < end).then(|| hay.get(k)).flatten().copied();
    let mut j = i;
    let left = at(j) == Some('<');
    if left {
        j += 1;
    }
    let shaft = at(j)?;
    if !matches!(shaft, '-' | '=') {
        return None;
    }
    let shaft_start = j;
    while j < end && at(j) == Some(shaft) {
        j += 1;
    }
    // Mixed shafts (`-==>`) are not an arrow.
    if matches!(at(j), Some('-' | '=')) {
        return None;
    }
    let shaft_len = j - shaft_start;
    let long = shaft_len >= 3;
    let right = at(j) == Some('>');
    let arrow = match (left, right, shaft) {
        (true, true, '-') => if long { '⟷' } else { '↔' },
        (true, true, '=') => if long { '⟺' } else { '⇔' },
        (false, true, '-') => if long { '⟶' } else { '→' },
        (false, true, '=') => if long { '⟹' } else { '⇒' },
        (true, false, '-') => if long { '⟵' } else { '←' },
        _ => return None,
    };
    let span = ArrowSpan { left, right, shaft: shaft_len as u32, double: shaft == '=' };
    Some((j + usize::from(right) - i, arrow, span))
}

/// Every ASCII arrow (`->`, `<-`, `=>`, `<->`, `<=>` with any number of shaft characters)
/// inside `within`, with the arrow it becomes (long arrows for 3+ shaft chars).
pub fn ascii_arrows(hay: &[char], within: Range<usize>) -> Vec<(Range<usize>, char, ArrowSpan)> {
    let end = within.end.min(hay.len());
    let mut out = Vec::new();
    let mut i = within.start;
    while i < end {
        match ascii_arrow_at(hay, i, end) {
            Some((n, arrow, span)) => {
                out.push((i..i + n, arrow, span));
                i += n;
            }
            None => i += 1,
        }
    }
    out
}

/// Fullwidth punctuation a hand writes half-width.
const HALF_WIDTH: [(char, char); 7] = [('，', ','), ('；', ';'), ('：', ':'), ('！', '!'), ('？', '?'), ('（', '('), ('）', ')')];

/// Every `，；：！？（）` inside `within`, with its half-width form.
pub fn fullwidth_punct(hay: &[char], within: Range<usize>) -> Vec<(Range<usize>, char)> {
    let end = within.end.min(hay.len());
    (within.start..end).filter_map(|i| HALF_WIDTH.iter().find(|(f, _)| *f == hay[i]).map(|&(_, h)| (i..i + 1, h))).collect()
}

/// Pictographic emoji (and the joiners / variation selector that glue them), which a pen can't
/// write. Dingbats such as ✓ ✗ ★ stay: they are marks people write by hand.
fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F000..=0x1FAFF | 0xFE0F | 0x200D)
}

/// Markdown marks inside `within`, each with what replaces it: headings `#`, quotes `>`, rules
/// `---` (the whole line goes), `**` `__` `~~` and backticks, footnote refs `[^1]`, emoji, and
/// links `[text](url)` / `![alt](url)` (the text stays). List bullets `*` `+` become `-`. A
/// single `*` or `_` stays: it may be a product or a subscript.
pub fn markdown_marks(hay: &[char], within: Range<usize>) -> Vec<(Range<usize>, String)> {
    let end = within.end.min(hay.len());
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    let mut push = |r: Range<usize>, s: &str| {
        if r.end <= end {
            out.push((r, s.to_string()));
        }
    };
    let line_end = |i: usize| hay[i..].iter().position(|&c| c == '\n').map_or(hay.len(), |k| i + k);
    let mut i = within.start;
    while i < end {
        if i == 0 || hay[i - 1] == '\n' {
            let e = line_end(i);
            let line: Vec<char> = hay[i..e].iter().copied().filter(|c| !c.is_whitespace()).collect();
            if line.len() >= 3 && matches!(line[0], '-' | '*' | '_') && line.iter().all(|&c| c == line[0]) {
                push(i..(e + 1).min(hay.len()), "");
                i = e + 1;
                continue;
            }
            let mut j = i;
            while j < e && matches!(hay[j], ' ' | '\t' | '\u{3000}') {
                j += 1;
            }
            // `> > quote`, then `## heading` or a `* item` bullet.
            let start = j;
            while j < e && hay[j] == '>' {
                j += 1;
                while j < e && hay[j] == ' ' {
                    j += 1;
                }
            }
            let hashes = hay[j..e].iter().take_while(|&&c| c == '#').count();
            if (1..=6).contains(&hashes) && hay.get(j + hashes) == Some(&' ') {
                j += hashes + 1;
            }
            if j > start {
                push(start..j, "");
            } else if matches!(hay.get(j), Some('*' | '+')) && hay.get(j + 1) == Some(&' ') {
                push(j..j + 1, "-");
                i = j + 1;
                continue;
            }
            i = j.max(i);
            if i >= end {
                break;
            }
        }
        let c = hay[i];
        let next = hay.get(i + 1).copied();
        if (c == '[' || (c == '!' && next == Some('['))) && let Some(n) = markdown_link(hay, i, line_end(i)) {
            let open = if c == '!' { 2 } else { 1 };
            if hay.get(i + 1) == Some(&'^') {
                push(i..n.close + 1, "");
            } else {
                push(i..i + open, "");
                push(n.text_end..n.close + 1, "");
            }
            i = n.close + 1;
            continue;
        }
        if matches!((c, next), ('*', Some('*')) | ('_', Some('_')) | ('~', Some('~'))) {
            push(i..i + 2, "");
            i += 2;
            continue;
        }
        if c == '`' || is_emoji(c) {
            push(i..i + 1, "");
        }
        i += 1;
    }
    out
}

/// Where a `[text](url)` or `[^note]` starting at `at` ends (on one line, before `eol`).
struct Link {
    /// The `]`.
    text_end: usize,
    /// The last char: `)`, or `]` for a footnote.
    close: usize,
}

fn markdown_link(hay: &[char], at: usize, eol: usize) -> Option<Link> {
    let open = if hay[at] == '!' { at + 1 } else { at };
    let text_end = open + 1 + hay[open + 1..eol].iter().position(|&c| c == ']')?;
    if hay.get(open + 1) == Some(&'^') && hay[at] == '[' {
        return (text_end > open + 2).then_some(Link { text_end, close: text_end });
    }
    if hay.get(text_end + 1) != Some(&'(') {
        return None;
    }
    let close = text_end + 2 + hay[text_end + 2..eol].iter().position(|&c| c == ')')?;
    Some(Link { text_end, close })
}

/// Every `。` / `．` that ends a paragraph inside `within` (only spaces may follow it before the
/// line break): 解题 / 手写 mode drops them.
pub fn final_periods(hay: &[char], within: Range<usize>) -> Vec<Range<usize>> {
    let end = within.end.min(hay.len());
    (within.start..end)
        .filter(|&i| matches!(hay[i], '。' | '．') && hay[i + 1..].iter().find(|&&c| !is_gap(c)).is_none_or(|&c| c == '\n'))
        .map(|i| i..i + 1)
        .collect()
}

/// The blank lines at the start of `within` (only when it starts at a line start): the range
/// covering them including their line breaks, and how many lines it is. A line is blank when
/// only whitespace is on it; a final blank line at the end of the text may have no line break.
pub fn leading_blank_lines(hay: &[char], within: Range<usize>) -> Option<(Range<usize>, usize)> {
    let end = within.end.min(hay.len());
    let start = within.start.min(end);
    if start > 0 && hay[start - 1] != '\n' {
        return None;
    }
    let mut i = start;
    let mut lines = 0;
    while i < end {
        let line_end = hay[i..end].iter().position(|&c| c == '\n').map(|k| i + k);
        let content_end = line_end.unwrap_or(end);
        if !hay[i..content_end].iter().all(|c| c.is_whitespace()) {
            break;
        }
        match line_end {
            Some(nl) => {
                i = nl + 1;
                lines += 1;
            }
            None => {
                // The last blank line only counts when the whole line (to the text end) is selected.
                if end < hay.len() {
                    break;
                }
                i = end;
                lines += 1;
            }
        }
    }
    (lines > 0).then_some((start..i, lines))
}

/// Every run of spaces inside `within` (on one line) whose neighbours `hit(left, right)` accepts,
/// left to right.
fn gap_runs(hay: &[char], within: Range<usize>, hit: impl Fn(char, char) -> bool) -> Vec<Range<usize>> {
    gap_runs_at(hay, within, |before, rest| hit(before[before.len() - 1], rest[0]))
}

/// [`gap_runs`] whose test sees the text up to the run (`before`, its last char the left
/// neighbour) and from it on (`rest`, its first char the right neighbour).
fn gap_runs_at(hay: &[char], within: Range<usize>, hit: impl Fn(&[char], &[char]) -> bool) -> Vec<Range<usize>> {
    let end = within.end.min(hay.len());
    let mut out = Vec::new();
    let mut i = within.start;
    while i < end {
        if !is_gap(hay[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < hay.len() && is_gap(hay[i]) {
            i += 1;
        }
        if start == 0 || i >= hay.len() {
            continue;
        }
        if hit(&hay[..start], &hay[i..]) {
            out.push(start..i.min(end));
        }
    }
    out
}

impl EditDoc {
    /// 消除首行空行: the blank lines at the start of the selection or the whole text (one undo
    /// step); returns how many blank lines were removed.
    pub fn remove_leading_blank_lines(&mut self) -> usize {
        let within = self.clean_range();
        let Some((range, lines)) = leading_blank_lines(self.chars(), within.clone()) else { return 0 };
        self.apply_clean(within, vec![(range, String::new())]);
        lines
    }

    /// 一键消除中英/中数空格 in the selection, or the whole text when nothing is selected (one
    /// undo step); returns how many runs were removed.
    pub fn remove_cjk_latin_spaces(&mut self) -> usize {
        let sel = self.selection();
        let within = if sel.is_empty() { 0..self.len() } else { sel };
        let hits = cjk_latin_spaces(self.chars(), within);
        let n = hits.len();
        if n > 0 {
            self.replace_many(hits.into_iter().map(|r| (r, String::new())).collect());
        }
        n
    }

    /// 消除标点空格: spaces between punctuation and text in the selection, or the whole text when
    /// nothing is selected (one undo step); returns how many runs were removed.
    pub fn remove_punct_spaces(&mut self) -> usize {
        let sel = self.selection();
        let within = if sel.is_empty() { 0..self.len() } else { sel };
        let hits = punct_spaces(self.chars(), within);
        let n = hits.len();
        if n > 0 {
            self.replace_many(hits.into_iter().map(|r| (r, String::new())).collect());
        }
        n
    }

    /// The selection, or the whole text when nothing is selected: what a 文本清理 works on.
    fn clean_range(&self) -> Range<usize> {
        let sel = self.selection();
        if sel.is_empty() { 0..self.len() } else { sel }
    }

    /// Apply `edits` (one undo step) and return `within` grown or shrunk by the length change,
    /// so the next clean-up in a chain still covers the same text.
    fn apply_clean(&mut self, within: Range<usize>, edits: Vec<(Range<usize>, String)>) -> Range<usize> {
        let removed: usize = edits.iter().map(|e| e.0.len()).sum();
        let added: usize = edits.iter().map(|e| e.1.chars().count()).sum();
        self.replace_many(edits);
        within.start..(within.end + added).saturating_sub(removed)
    }

    /// 符号两侧空格: spaces around arrows and `= + < >` in the selection or the whole text (one
    /// undo step); returns how many runs were removed.
    pub fn remove_operator_spaces(&mut self) -> usize {
        let hits = operator_spaces(self.chars(), self.clean_range());
        let n = hits.len();
        let within = self.clean_range();
        self.apply_clean(within, hits.into_iter().map(|r| (r, String::new())).collect());
        n
    }

    /// 箭头: `->` `<-` `=>` `<->` `<=>` become `→ ← ⇒ ↔ ⇔` in the selection or the whole text (one
    /// undo step); returns how many were replaced.
    pub fn join_arrows(&mut self) -> usize {
        let within = self.clean_range();
        self.replace_arrows(within).1
    }

    /// Replace ASCII arrows inside `within` with their arrow chars, storing the source span on
    /// each char so layout keeps the pre-连笔 width (one undo step); returns the advanced range
    /// and how many arrows were replaced.
    fn replace_arrows(&mut self, within: Range<usize>) -> (Range<usize>, usize) {
        let hits = ascii_arrows(self.chars(), within.clone());
        if hits.is_empty() {
            return (within, 0);
        }
        let removed: usize = hits.iter().map(|(r, ..)| r.len()).sum();
        let added = self.replace_arrows_spanned(hits);
        (within.start..(within.end + added).saturating_sub(removed), added)
    }

    /// 标点半角: `，；：！？（）` become `,;:!?()` in the selection or the whole text (one undo
    /// step); returns how many were replaced.
    pub fn halve_punct(&mut self) -> usize {
        let within = self.clean_range();
        let hits = fullwidth_punct(self.chars(), within.clone());
        let n = hits.len();
        self.apply_clean(within, hits.into_iter().map(|(r, c)| (r, c.to_string())).collect());
        n
    }

    /// 清理 Markdown 标记 in the selection or the whole text (one undo step); returns how many
    /// marks went.
    pub fn clean_markdown(&mut self) -> usize {
        let within = self.clean_range();
        let edits = markdown_marks(self.chars(), within.clone());
        let n = edits.len();
        self.apply_clean(within, edits);
        n
    }

    /// 去句末句号 (解题 / 手写 mode): the `。` that ends each paragraph in the selection or the
    /// whole text (one undo step); returns how many went.
    pub fn drop_final_periods(&mut self) -> usize {
        let within = self.clean_range();
        let hits = final_periods(self.chars(), within.clone());
        let n = hits.len();
        self.apply_clean(within, hits.into_iter().map(|r| (r, String::new())).collect());
        n
    }

    /// The arrows 箭头写成一笔 would write in the selection or the whole text (each once), so
    /// the caller can check the font has them first.
    pub fn arrows_to_join(&self) -> Vec<char> {
        let mut v: Vec<char> = ascii_arrows(self.chars(), self.clean_range()).into_iter().map(|(_, c, _)| c).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// 一键按手写整理: every clean-up in turn (首行空行 first, then 箭头 when `arrows`, 标点半角,
    /// then the 符号 / 中英 / 标点 spaces) on the selection or the whole text, as one undo step;
    /// returns how many changes were made. Without `arrows`, `->` keeps its two characters
    /// (spaces around it still go).
    pub fn clean_for_handwriting(&mut self, arrows: bool) -> usize {
        let mark = self.undo_mark();
        let mut within = self.clean_range();
        let mut n = 0;
        if let Some((range, lines)) = leading_blank_lines(self.chars(), within.clone()) {
            n += lines;
            within = self.apply_clean(within, vec![(range, String::new())]);
        }
        if arrows {
            let (next, replaced) = self.replace_arrows(within);
            within = next;
            n += replaced;
        }
        type Pass = fn(&[char], Range<usize>) -> Vec<(Range<usize>, String)>;
        let passes: [Pass; 4] = [
            |h, w| fullwidth_punct(h, w).into_iter().map(|(r, c)| (r, c.to_string())).collect(),
            |h, w| operator_spaces(h, w).into_iter().map(|r| (r, String::new())).collect(),
            |h, w| cjk_latin_spaces(h, w).into_iter().map(|r| (r, String::new())).collect(),
            |h, w| punct_spaces(h, w).into_iter().map(|r| (r, String::new())).collect(),
        ];
        for pass in passes {
            let edits = pass(self.chars(), within.clone());
            n += edits.len();
            within = self.apply_clean(within, edits);
        }
        self.fold_undo_since(mark);
        n
    }

    pub fn find_all(&self, needle: &str, o: FindOpts) -> Vec<Range<usize>> {
        find_in(self.chars(), needle, o)
    }

    /// 全部替换 (one undo step); returns how many were replaced. Replaced text gets fresh ids
    /// and the formatting of the text it replaces; every other char keeps its id.
    pub fn replace_all(&mut self, needle: &str, with: &str, o: FindOpts) -> usize {
        let hits = self.find_all(needle, o);
        let n = hits.len();
        self.replace_many(hits.into_iter().map(|r| (r, with.to_string())).collect());
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(match_case: bool, fold_width: bool) -> FindOpts {
        FindOpts { match_case, fold_width }
    }

    #[test]
    fn matches_never_overlap() {
        let d = EditDoc::from_text("aaaa ab");
        assert_eq!(d.find_all("aa", FindOpts::default()), vec![0..2, 2..4]);
        assert_eq!(d.find_all("aaa", FindOpts::default()), vec![0..3]);
        assert!(d.find_all("", FindOpts::default()).is_empty());
        assert!(d.find_all("zz", FindOpts::default()).is_empty());
    }

    #[test]
    fn case_and_width_options() {
        let d = EditDoc::from_text("Abc ＡＢＣ abc");
        assert_eq!(d.find_all("abc", opts(false, false)), vec![0..3, 8..11]);
        assert_eq!(d.find_all("abc", opts(true, false)), vec![8..11]);
        assert_eq!(d.find_all("abc", opts(false, true)), vec![0..3, 4..7, 8..11]);
        assert_eq!(d.find_all("ABC", opts(true, true)), vec![4..7]);
        // The ideographic space is a space when widths fold.
        let d = EditDoc::from_text("你\u{3000}好");
        assert_eq!(d.find_all("你 好", opts(false, true)), vec![0..3]);
    }

    #[test]
    fn cjk_latin_spaces_go_latin_word_spaces_stay() {
        let mut d = EditDoc::from_text("用 Rust 写 2 个  demo，hello world ， ok\n中\u{3000}A");
        assert_eq!(d.remove_cjk_latin_spaces(), 8);
        assert_eq!(d.text(), "用Rust写2个demo，hello world，ok\n中A");
        assert!(d.undo());
        assert_eq!(d.text(), "用 Rust 写 2 个  demo，hello world ， ok\n中\u{3000}A");
        // A space across a newline, or between two Chinese chars, stays.
        let mut d = EditDoc::from_text("中 \nA 中 文");
        assert_eq!(d.remove_cjk_latin_spaces(), 1);
        assert_eq!(d.text(), "中 \nA中 文");
    }

    #[test]
    fn punct_spaces_go_english_spacing_stays() {
        let src = "你好 ， 世界 。 「 引 」 Hello , world ( x ) ok. 中文, 好 (注)\n句号 \u{3000}。";
        let mut d = EditDoc::from_text(src);
        assert_eq!(d.remove_punct_spaces(), 14);
        assert_eq!(d.text(), "你好，世界。「引」Hello, world (x) ok.中文,好(注)\n句号。");
        assert!(d.undo());
        assert_eq!(d.text(), src);
        // Between two words, or across a newline, nothing goes.
        let mut d = EditDoc::from_text("中 文 a b ok. \n，x");
        assert_eq!(d.remove_punct_spaces(), 0);
    }

    #[test]
    fn operator_spaces_go_minus_spaces_stay() {
        let mut d = EditDoc::from_text("SP:21H -> 20H;A = b + c, 5 - 3, x <- y, p => q\nend");
        assert_eq!(d.remove_operator_spaces(), 10);
        assert_eq!(d.text(), "SP:21H->20H;A=b+c, 5 - 3, x<-y, p=>q\nend");
        assert!(d.undo());
        // A space at the start of a line (after the newline) stays.
        let mut d = EditDoc::from_text("a=\n b");
        assert_eq!(d.remove_operator_spaces(), 0);
    }

    #[test]
    fn ascii_arrows_become_one_arrow() {
        let mut d = EditDoc::from_text("a->b<-c=>d<->e<=>f, 5 - 3 > 2");
        assert_eq!(d.join_arrows(), 5);
        assert_eq!(d.text(), "a→b←c⇒d↔e⇔f, 5 - 3 > 2");
    }

    #[test]
    fn arrows_with_many_shaft_chars_become_one_arrow() {
        let mut d = EditDoc::from_text("a <---- b ----> c <----> d ===> e <===> f <-- g <= h");
        assert_eq!(d.remove_operator_spaces(), 14);
        assert_eq!(d.text(), "a<----b---->c<---->d===>e<===>f<--g<=h");
        let before = d.text();
        assert_eq!(d.join_arrows(), 6);
        assert_eq!(d.text(), "a⟵b⟶c⟷d⟹e⟺f←g<=h");
        let spans: Vec<_> = (0..d.len()).filter_map(|i| d.document().attrs(i).tuning.and_then(|t| t.arrow)).collect();
        assert_eq!(spans.len(), 6);
        assert_eq!(spans[0], ArrowSpan { left: true, right: false, shaft: 4, double: false });
        assert_eq!(spans[1], ArrowSpan { left: false, right: true, shaft: 4, double: false });
        assert_eq!(spans[2], ArrowSpan { left: true, right: true, shaft: 4, double: false });
        assert_eq!(spans[3], ArrowSpan { left: false, right: true, shaft: 3, double: true });
        assert_eq!(spans[4], ArrowSpan { left: true, right: true, shaft: 3, double: true });
        assert_eq!(spans[5], ArrowSpan { left: true, right: false, shaft: 2, double: false });
        assert!(d.undo());
        assert_eq!(d.text(), before);
        // 1–2 shaft chars stay short; 3+ become long; a lone `<=` is not an arrow.
        let mut d = EditDoc::from_text("<---> <= <-> <==> <-------- -------->");
        assert_eq!(d.join_arrows(), 5);
        assert_eq!(d.text(), "⟷ <= ↔ ⇔ ⟵ ⟶");
    }

    #[test]
    fn leading_blank_lines_go_only_at_the_start() {
        let src = "\n \t\n\u{3000}\n第一行  \n\n第二行";
        let mut d = EditDoc::from_text(src);
        assert_eq!(d.remove_leading_blank_lines(), 3);
        assert_eq!(d.text(), "第一行  \n\n第二行");
        assert!(d.undo());
        assert_eq!(d.text(), src);
        assert!(!d.undo());
        // Indentation on the first text line and blank lines further in stay.
        let mut d = EditDoc::from_text("  第一行\n\n第二行");
        assert_eq!(d.remove_leading_blank_lines(), 0);
        assert_eq!(d.text(), "  第一行\n\n第二行");
        // Only the selected range: a blank line at its start goes, a partial line does not.
        let mut d = EditDoc::from_text("甲\n\n \n乙");
        d.select_range(2..6);
        assert_eq!(d.remove_leading_blank_lines(), 2);
        assert_eq!(d.text(), "甲\n乙");
        let mut d = EditDoc::from_text("甲\n   \n乙");
        d.select_range(3..4);
        assert_eq!(d.remove_leading_blank_lines(), 0);
        assert_eq!(d.text(), "甲\n   \n乙");
    }

    #[test]
    fn handwriting_cleanup_removes_leading_blank_lines_with_everything_else() {
        let src = "\n \nSP：21H -> 20H\n\n下一行";
        let mut d = EditDoc::from_text(src);
        assert!(d.clean_for_handwriting(true) > 0);
        assert_eq!(d.text(), "SP:21H→20H\n\n下一行");
        assert!(d.undo());
        assert_eq!(d.text(), src);
        // One-click clean-up respects the selection and its order: the leading blanks go first,
        // then the arrow and spaces inside the selected text are still cleaned.
        let mut d = EditDoc::from_text("开头\n\n \nA：1 -> 2\n尾");
        d.select_range(3..13);
        assert!(d.clean_for_handwriting(true) > 0);
        assert_eq!(d.text(), "开头\nA:1→2\n尾");
        assert!(d.undo());
        assert_eq!(d.text(), "开头\n\n \nA：1 -> 2\n尾");
    }

    #[test]
    fn fullwidth_punct_goes_half() {
        let mut d = EditDoc::from_text("甲：乙；丙，丁！（戊）？。、");
        assert_eq!(d.halve_punct(), 7);
        assert_eq!(d.text(), "甲:乙;丙,丁!(戊)?。、");
    }

    #[test]
    fn handwriting_cleanup_is_one_undo_step_and_respects_the_selection() {
        let src = "SP：21H -> 20H；A：1FH -> 21H。 用 Rust 写";
        let mut d = EditDoc::from_text(src);
        assert!(d.clean_for_handwriting(true) > 0);
        assert_eq!(d.text(), "SP:21H→20H;A:1FH→21H。用Rust写");
        assert!(d.undo());
        assert_eq!(d.text(), src);
        assert!(!d.undo());
        // Only the selection: the first line.
        let mut d = EditDoc::from_text("a -> b ， c\nd -> e");
        d.select_range(0..10);
        d.clean_for_handwriting(true);
        // `，` turns into `,`, which keeps English spacing before a Latin word.
        assert_eq!(d.text(), "a→b, c\nd -> e");
    }

    #[test]
    fn handwriting_cleanup_removes_spaces_around_converted_long_arrows() {
        let mut d = EditDoc::from_text("PA0  <--------  S1\nPC0  -------->  LED1");
        assert!(d.clean_for_handwriting(true) > 0);
        assert_eq!(d.text(), "PA0⟵S1\nPC0⟶LED1");
        assert!(d.undo());
    }

    #[test]
    fn handwriting_cleanup_halves_punctuation_before_punct_spaces() {
        let mut d = EditDoc::from_text("中 ， A");
        assert!(d.clean_for_handwriting(true) > 0);
        assert_eq!(d.text(), "中, A");
        assert!(d.undo());
    }

    #[test]
    fn handwriting_cleanup_of_register_notes() {
        let mut d = EditDoc::from_text("SP:21H -> 20H；A:1FH -> 21H；\n30H:24H -> 20H；PSW：01H -> 24H。");
        assert_eq!(d.arrows_to_join(), vec!['→']);
        d.clean_for_handwriting(true);
        assert_eq!(d.text(), "SP:21H→20H;A:1FH→21H;\n30H:24H→20H;PSW:01H→24H。");
        // Keeping the arrows as typed: `->` stays, the spaces around it still go.
        let mut d = EditDoc::from_text("SP:21H -> 20H；A：1FH");
        d.clean_for_handwriting(false);
        assert_eq!(d.text(), "SP:21H->20H;A:1FH");
    }

    #[test]
    fn markdown_marks_go_the_text_stays() {
        let src = "# 标题\n> 引用 **重点** 和 `代码`\n---\n* 第一项 [链接](http://x.cn) ![图](a.png)\n+ 第二项[^1] 2*3 a_b ✓ 好🎉\n## \n#不是标题";
        let mut d = EditDoc::from_text(src);
        assert!(d.clean_markdown() > 0);
        assert_eq!(d.text(), "标题\n引用 重点 和 代码\n- 第一项 链接 图\n- 第二项 2*3 a_b ✓ 好\n\n#不是标题");
        assert!(d.undo());
        assert_eq!(d.text(), src);
        // Only the selection: the second line keeps its marks.
        let mut d = EditDoc::from_text("**甲**\n**乙**");
        d.select_range(0..5);
        assert_eq!(d.clean_markdown(), 2);
        assert_eq!(d.text(), "甲\n**乙**");
        // A rule of stars or underscores, spaced or not, goes with its line.
        let mut d = EditDoc::from_text("上\n* * *\n___\n下");
        d.clean_markdown();
        assert_eq!(d.text(), "上\n下");
    }

    #[test]
    fn final_periods_go_inner_ones_stay() {
        let mut d = EditDoc::from_text("解：因为 a=b。所以 b=a。\n得证．  \n他说：“好。”\n。");
        assert_eq!(d.drop_final_periods(), 3);
        assert_eq!(d.text(), "解：因为 a=b。所以 b=a\n得证  \n他说：“好。”\n");
        assert!(d.undo());
        assert_eq!(d.drop_final_periods(), 3);
    }

    #[test]
    fn cjk_latin_spaces_respect_the_range() {
        let hay: Vec<char> = "中 A 中 B".chars().collect();
        assert_eq!(cjk_latin_spaces(&hay, 0..hay.len()), vec![1..2, 3..4, 5..6]);
        assert_eq!(cjk_latin_spaces(&hay, 2..5), vec![3..4]);
    }

    #[test]
    fn replace_all_keeps_other_ids_and_undoes_at_once() {
        let mut d = EditDoc::from_text("猫和狗，猫和鸟");
        let before = d.ids().to_vec();
        assert_eq!(d.replace_all("猫", "小猫", FindOpts::default()), 2);
        assert_eq!(d.text(), "小猫和狗，小猫和鸟");
        // Untouched chars keep their ids; the new ones are fresh.
        let after = d.ids();
        assert_eq!(&after[2..5], &before[1..4]);
        assert_eq!(&after[7..], &before[5..]);
        assert!(!before.contains(&after[0]) && !before.contains(&after[1]));
        assert!(d.undo());
        assert_eq!(d.text(), "猫和狗，猫和鸟");
        assert!(!d.undo());
    }
}
