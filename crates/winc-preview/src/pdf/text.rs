//! PDF 页面上的文字及其位置，供预览中选择、复制文字。
//!
//! 系统的 PDF 渲染器（Windows 的 `Windows.Data.Pdf`、macOS 的 CoreGraphics、poppler-utils）只把
//! 页面画成位图，不给出文字。这里用 `hayro-interpret` 解释页面的内容流取出各个字形：文字按字体的
//! `ToUnicode` 表、编码和字形名换算，外框由字形的变换和步进宽度得到。
//!
//! 字形按内容流中出现的次序排列。TeX 等排版程序按阅读次序输出，多栏的文档也是一栏读完再读下一栏，
//! 因此按这个次序选择的文字与阅读的次序一致。

use std::sync::Arc;

use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};

/// 字形空间中一个字的高度（em 的千分之一），与字体单位相同。
const UNITS_PER_EM: f64 = 1000.0;
/// 字形外框的下沿和上沿（em 的千分之一）：按常见字体的下伸部和上伸部估算。
const DESCENT: f64 = -200.0;
const ASCENT: f64 = 800.0;
/// 字形之间的空隙超过字高的这一比例时，复制时插入空格，也不再算同一个词。
const SPACE_GAP: f32 = 0.15;
/// 两个字形的纵向中心相差小于字高的这一比例时算在同一行。
const SAME_LINE: f32 = 0.5;

/// 一个字形：对应的文字在 [`PageText`] 中的范围，和字形的外框（点，从页面左上角算起，显示时的
/// 方向）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextGlyph {
    start: u32,
    end: u32,
    /// 外框的左边。
    pub left: f32,
    /// 外框的上边。
    pub top: f32,
    /// 外框的右边。
    pub right: f32,
    /// 外框的下边。
    pub bottom: f32,
}

impl TextGlyph {
    /// 外框的高度，至少为 1 点。
    fn height(&self) -> f32 {
        (self.bottom - self.top).max(1.0)
    }

    /// 外框纵向的中心。
    fn middle(&self) -> f32 {
        (self.top + self.bottom) / 2.0
    }

    /// 与 `other` 是否在同一行。
    fn same_line(&self, other: &TextGlyph) -> bool {
        let height = self.height().min(other.height());
        (self.middle() - other.middle()).abs() < height * SAME_LINE
    }

    /// 从这个字形到 `next` 之间是否有可以看作空格的空隙。
    fn gap_before(&self, next: &TextGlyph) -> bool {
        next.left - self.right > self.height().min(next.height()) * SPACE_GAP
    }

    /// 纵向坐标 `y` 到外框的距离，在外框的上下边之间时为 0。
    fn distance_y(&self, y: f32) -> f32 {
        (self.top - y).max(y - self.bottom).max(0.0)
    }

    /// 横向坐标 `x` 到外框的距离，在外框的左右边之间时为 0。
    fn distance_x(&self, x: f32) -> f32 {
        (self.left - x).max(x - self.right).max(0.0)
    }
}

/// 一页上的文字：各个字形按内容流中出现的次序排列。
///
/// 选择用字形之间的边界表示：边界 `i` 在第 `i` 个字形之前，取值从 0 到 [`PageText::len`]。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageText {
    /// 各字形的文字，依次相接。
    text: String,
    glyphs: Vec<TextGlyph>,
}

impl PageText {
    /// 字形的个数。
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// 这一页上是否没有文字。
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// 各个字形。
    pub fn glyphs(&self) -> &[TextGlyph] {
        &self.glyphs
    }

    /// 第 `i` 个字形的文字；没有对应的文字（字体中没有换算表）时为空。
    pub fn glyph_text(&self, i: usize) -> &str {
        self.glyphs
            .get(i)
            .and_then(|g| self.text.get(g.start as usize..g.end as usize))
            .unwrap_or("")
    }

    /// 返回 (`x`, `y`)（点）处的字形；不在任何字形上时为 `None`。
    pub fn glyph_at(&self, x: f32, y: f32) -> Option<usize> {
        self.glyphs
            .iter()
            .position(|g| g.distance_x(x) == 0.0 && g.distance_y(y) == 0.0)
    }

    /// 返回离 (`x`, `y`)（点）最近的字形边界：先找纵向最近的一行，再找行中横向最近的字形，按落在
    /// 它的左半边或右半边取它之前或之后的边界。没有文字时为 0。
    pub fn boundary_at(&self, x: f32, y: f32) -> usize {
        let Some(line) = (self.glyphs.iter())
            .map(|g| g.distance_y(y))
            .min_by(f32::total_cmp)
        else {
            return 0;
        };
        let nearest = (self.glyphs.iter().enumerate())
            .filter(|(_, g)| g.distance_y(y) <= line + 0.5)
            .min_by(|a, b| a.1.distance_x(x).total_cmp(&b.1.distance_x(x)));
        match nearest {
            Some((i, g)) if x > (g.left + g.right) / 2.0 => i + 1,
            Some((i, _)) => i,
            None => 0,
        }
    }

    /// 第 `i` 个字形所在的词的边界：同一行上相邻、之间没有空隙的字母和数字。第 `i` 个字形不是
    /// 字母或数字时只有它自己。
    pub fn word_at(&self, i: usize) -> (usize, usize) {
        let word = |k: usize| {
            let text = self.glyph_text(k);
            !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_')
        };
        let joined = |a: usize, b: usize| {
            let (a, b) = (&self.glyphs[a], &self.glyphs[b]);
            a.same_line(b) && !a.gap_before(b)
        };
        self.expand(i, |a, b| word(a) && word(b) && joined(a, b), word)
    }

    /// 第 `i` 个字形所在的一行的边界：内容流中相邻、在同一行上的字形。
    pub fn line_at(&self, i: usize) -> (usize, usize) {
        let joined = |a: usize, b: usize| self.glyphs[a].same_line(&self.glyphs[b]);
        self.expand(i, joined, |_| true)
    }

    /// 从第 `i` 个字形向两边扩展，`joined(a, a + 1)` 为真时相邻的两个字形属于同一段；`member`
    /// 为假时只有第 `i` 个字形自己。
    fn expand(
        &self,
        i: usize,
        joined: impl Fn(usize, usize) -> bool,
        member: impl Fn(usize) -> bool,
    ) -> (usize, usize) {
        if self.glyphs.is_empty() {
            return (0, 0);
        }
        let i = i.min(self.glyphs.len() - 1);
        if !member(i) {
            return (i, i + 1);
        }
        let mut start = i;
        while start > 0 && joined(start - 1, start) {
            start -= 1;
        }
        let mut end = i + 1;
        while end < self.glyphs.len() && joined(end - 1, end) {
            end += 1;
        }
        (start, end)
    }

    /// 边界 `from` 到 `to` 之间的文字：换行处插入换行符，字形之间有空隙处插入空格。
    pub fn copy(&self, from: usize, to: usize) -> String {
        let (from, to) = (from.min(to), to.max(from).min(self.glyphs.len()));
        let mut out = String::new();
        for i in from..to {
            if i > from {
                let (prev, here) = (&self.glyphs[i - 1], &self.glyphs[i]);
                if !prev.same_line(here) {
                    out.push('\n');
                } else if prev.gap_before(here) {
                    out.push(' ');
                }
            }
            out.push_str(self.glyph_text(i));
        }
        out
    }

    /// 边界 `from` 到 `to` 之间的字形覆盖的区域（点）：同一行上相邻的字形合成一个矩形，各为左、
    /// 上、右、下。
    pub fn marks(&self, from: usize, to: usize) -> Vec<[f32; 4]> {
        let (from, to) = (from.min(to), to.max(from).min(self.glyphs.len()));
        let mut out: Vec<[f32; 4]> = Vec::new();
        for i in from..to {
            let g = &self.glyphs[i];
            let joins = i > from && self.glyphs[i - 1].same_line(g);
            match out.last_mut() {
                Some(last) if joins => {
                    last[0] = last[0].min(g.left);
                    last[1] = last[1].min(g.top);
                    last[2] = last[2].max(g.right);
                    last[3] = last[3].max(g.bottom);
                }
                _ => out.push([g.left, g.top, g.right, g.bottom]),
            }
        }
        out
    }
}

/// 打开的 PDF，用来逐页取出文字；文件内容在各页之间共用。
pub struct TextDocument {
    pdf: Pdf,
}

impl TextDocument {
    /// 打开内容为 `bytes` 的 PDF；不是有效的 PDF 或已加密时为 `None`。
    pub fn new(bytes: Arc<Vec<u8>>) -> Option<TextDocument> {
        let pdf = Pdf::new(bytes).ok()?;
        Some(TextDocument { pdf })
    }

    /// 页数。
    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    /// 取出第 `index` 页（从 0 起）上的文字；页号超出范围时为 `None`。
    pub fn page(&self, index: usize) -> Option<PageText> {
        let page = self.pdf.pages().get(index)?;
        let (width, height) = page.render_dimensions();
        let cache = InterpreterCache::new();
        let bounds = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let initial = Affine::new(page.initial_transform(true).as_coeffs());
        let mut context = Context::new(
            initial,
            bounds,
            &cache,
            self.pdf.xref(),
            InterpreterSettings::default(),
        );
        let mut collect = Collect {
            page: bounds,
            text: PageText::default(),
        };
        interpret_page(page, &mut context, &mut collect);
        Some(collect.text)
    }
}

/// 解释页面时收集字形的设备，其余的绘制都忽略。
struct Collect {
    /// 页面的范围（点）：完全在它之外的字形不收。
    page: Rect,
    text: PageText,
}

impl Device<'_> for Collect {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}

    fn push_clip_path(&mut self, _: &ClipPath) {}

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        for glyph in run.glyphs() {
            let transform = props.transform * glyph.transform();
            let advance = match &**glyph {
                Glyph::Outline(outline) => outline.advance_width(),
                Glyph::Type3(type3) => type3.advance_width(),
            };
            let advance = f64::from(advance.unwrap_or(0.0)).max(UNITS_PER_EM * 0.1);
            let corners = [
                Point::new(0.0, DESCENT),
                Point::new(advance, DESCENT),
                Point::new(0.0, ASCENT),
                Point::new(advance, ASCENT),
            ]
            .map(|p| transform * p);
            let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
            let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            for p in corners {
                (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
            }
            let outside = x1 < self.page.x0 || x0 > self.page.x1;
            if outside || y1 < self.page.y0 || y0 > self.page.y1 || !x0.is_finite() {
                continue;
            }
            let text = &mut self.text;
            let start = text.text.len() as u32;
            match glyph.as_unicode() {
                Some(BfString::Char(c)) => text.text.push(c),
                Some(BfString::String(s)) => text.text.push_str(&s),
                None => {}
            }
            text.glyphs.push(TextGlyph {
                start,
                end: text.text.len() as u32,
                left: x0 as f32,
                top: y0 as f32,
                right: x1 as f32,
                bottom: y1 as f32,
            });
        }
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}

    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
}

#[cfg(test)]
mod tests;
