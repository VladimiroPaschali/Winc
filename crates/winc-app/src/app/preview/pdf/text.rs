//! 在 PDF 预览中选择、复制文字。
//!
//! 各页的文字由一个文字线程取出（见 `winc_preview::pdf::text`）：绘制时请求视口附近的页，第一次
//! 请求时启动线程。远端主机上的文件和 Windows 上读进内存的文件与渲染线程共用同一份内容，不再读
//! 一次。
//!
//! 选择按字形之间的边界记录，起点和终点各为（页号，边界）：拖动选择一段，双击选一个词，三击选
//! 一行，全选选中整份文档。复制时还没取出文字的页先请求，全部取出后再写入剪贴板。

use std::sync::{Arc, mpsc};

use winc_editor::Unsupported;
use winc_i18n::t;
use winc_preview::pdf::text::{PageText, TextDocument};

use super::{Done, PdfPreview};
use crate::app::{App, Drag, Focus, UserEvent};

/// 选择的一端：页号（从 0 起）和该页上的字形边界（见 `PageText`）。
pub(crate) type Boundary = (usize, usize);

/// 拖动选择时超出预览区域每次滚动的最大距离（逻辑像素），同 Markdown 预览。
const DRAG_SCROLL: f32 = 60.0;
/// 选区底色的不透明度：底色画在页面位图之上，文字仍然可见。
pub(crate) const SELECTION_ALPHA: f32 = 0.4;
/// 最多保留多少页的文字：超过时只留下视口附近和选中范围内的页，其余的用到时再取。
const KEEP_TEXT_PAGES: usize = 48;
/// 文字线程的栈大小：解释嵌套很深的内容流时递归较深。
const TEXT_STACK: usize = 16 << 20;

impl PdfPreview {
    /// 选中的范围，起点在前；没有选择或选择为空时为 `None`。
    pub(crate) fn selected(&self) -> Option<(Boundary, Boundary)> {
        let (a, b) = self.selection?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    /// 第 `page` 页上选中的区域（点，各为左、上、右、下）；这一页上没有选中的文字时为空。
    pub(crate) fn selection_marks(&self, page: usize) -> Vec<[f32; 4]> {
        let (Some((from, to)), Some(text)) = (self.selected(), self.text.get(&page)) else {
            return Vec::new();
        };
        if page < from.0 || page > to.0 {
            return Vec::new();
        }
        let start = if page == from.0 { from.1 } else { 0 };
        let end = if page == to.0 { to.1 } else { text.len() };
        text.marks(start, end)
    }

    /// 窗口坐标 (`x`, `y`) 处的字形边界；该页的文字还没取出时为 `None`。
    fn boundary_at(&self, x: f32, y: f32) -> Option<(Boundary, Arc<PageText>)> {
        let (page, fx, fy) = self.page_at(x, y)?;
        let size = *self.pages.as_ref()?.as_ref().ok()?.get(page)?;
        let text = Arc::clone(self.text.get(&page)?);
        let (px, py) = (fx * size.width as f32, fy * size.height as f32);
        Some(((page, text.boundary_at(px, py)), text))
    }

    /// 窗口坐标 (`x`, `y`) 是否落在某个字形上。
    fn text_at(&self, x: f32, y: f32) -> bool {
        let Some((page, fx, fy)) = self.page_at(x, y) else {
            return false;
        };
        let (Some(Ok(pages)), Some(text)) = (self.pages.as_ref(), self.text.get(&page)) else {
            return false;
        };
        let Some(size) = pages.get(page) else {
            return false;
        };
        let (px, py) = (fx * size.width as f32, fy * size.height as f32);
        text.glyph_at(px, py).is_some()
    }

    /// 选中的文字；跨页时页与页之间换行。有页的文字还没取出时为 `None`。
    fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selected()?;
        let mut out = String::new();
        for page in from.0..=to.0 {
            let text = self.text.get(&page)?;
            let start = if page == from.0 { from.1 } else { 0 };
            let end = if page == to.0 { to.1 } else { text.len() };
            if page > from.0 && !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&text.copy(start, end));
        }
        Some(out)
    }

    /// 选中范围内还没取出文字的页。
    fn missing_text(&self) -> Vec<usize> {
        let Some((from, to)) = self.selected() else {
            return Vec::new();
        };
        (from.0..=to.0)
            .filter(|page| !self.text.contains_key(page))
            .collect()
    }
}

impl App {
    /// 当前标签是按文件打开的 PDF，且焦点在编辑区。
    pub(in crate::app) fn pdf_focused(&self) -> bool {
        self.focus == Focus::Editor
            && (self.editor.active()).is_some_and(|d| d.unsupported == Some(Unsupported::Pdf))
    }

    /// 是否在 PDF 预览中选中了文字，复制命令由预览处理。
    pub(in crate::app) fn pdf_text_selected(&self) -> bool {
        self.pdf_focused() && self.preview.pdf.selected().is_some()
    }

    /// 请求第 `pages` 页的文字（绘制时传入视口附近的页）；第一次请求时启动文字线程。保留的页
    /// 超过 [`KEEP_TEXT_PAGES`] 时丢掉 `pages` 和选中范围以外的页。
    pub(crate) fn request_pdf_text(&mut self, pages: impl IntoIterator<Item = usize>) {
        if self.active_pdf_path().is_none() {
            return;
        }
        let pages: Vec<usize> = pages.into_iter().collect();
        let proxy = self.link.proxy.clone();
        let pdf = &mut self.preview.pdf;
        if pdf.text.len() > KEEP_TEXT_PAGES {
            let selected = pdf.selected().map(|(from, to)| from.0..=to.0);
            pdf.text.retain(|page, _| {
                pages.contains(page) || selected.as_ref().is_some_and(|r| r.contains(page))
            });
        }
        for page in pages {
            if pdf.text.contains_key(&page) || pdf.text_requested.contains(&page) {
                continue;
            }
            if pdf.text_requests.is_none() {
                pdf.text_requests = start_text_thread(pdf, proxy.clone());
            }
            let Some(requests) = pdf.text_requests.as_ref() else {
                return;
            };
            if requests.send(page).is_ok() {
                pdf.text_requested.insert(page);
            }
        }
    }

    /// 指针在按文件打开的 PDF 的文字上：显示文本光标。
    pub(in crate::app) fn pdf_text_at(&self, x: f32, y: f32) -> bool {
        self.active_pdf_path().is_some()
            && self.preview.pdf.area.contains(x, y)
            && self.preview.pdf.text_at(x, y)
    }

    /// 当前标签是按文件打开的 PDF 时返回它的路径。
    fn active_pdf_path(&self) -> Option<&std::path::Path> {
        let doc = self.editor.active()?;
        (doc.unsupported == Some(Unsupported::Pdf))
            .then_some(doc.path.as_deref())
            .flatten()
    }

    /// 收下文字线程取出的第 `page` 页文字；等着复制的选择已经齐全时写入剪贴板。
    pub(super) fn pdf_text_ready(&mut self, page: usize, text: Option<Arc<PageText>>) {
        let pdf = &mut self.preview.pdf;
        pdf.text_requested.remove(&page);
        // 取不出文字的页按空白页处理，不再请求。
        pdf.text.insert(page, text.unwrap_or_default());
        if pdf.copy_pending && pdf.missing_text().is_empty() {
            pdf.copy_pending = false;
            self.copy_pdf_text();
        }
    }

    /// 在 PDF 上按下鼠标：开始拖动选择。`count` 为连续点击的次数：双击选词，三击选行，单击把
    /// 选择的起点放在按下处。按下处的文字还没取出时只清除选择。
    pub(in crate::app) fn press_pdf_text(&mut self, x: f32, y: f32, count: u8) {
        let pdf = &mut self.preview.pdf;
        pdf.drag_unit = None;
        let Some(((page, at), text)) = pdf.boundary_at(x, y) else {
            pdf.selection = None;
            self.request_redraw();
            return;
        };
        let glyph = at.min(text.len().saturating_sub(1));
        let unit = match count {
            2 => Some(text.word_at(glyph)),
            3 => Some(text.line_at(glyph)),
            _ => None,
        };
        let shift = self.pointer.modifiers.shift_key();
        let pdf = &mut self.preview.pdf;
        pdf.selection = match (unit, pdf.selection) {
            (Some((start, end)), _) => {
                pdf.drag_unit = Some((count, ((page, start), (page, end))));
                Some(((page, start), (page, end)))
            }
            // 按住 ⇧ 单击：从原来的起点选到这里。
            (None, Some((anchor, _))) if shift => Some((anchor, (page, at))),
            (None, _) => Some(((page, at), (page, at))),
        };
        self.pointer.drag = Drag::PdfText;
        self.request_redraw();
    }

    /// 拖动选择到窗口坐标 (`x`, `y`)：超出预览区域上下边时滚动。
    pub(in crate::app) fn drag_pdf_text(&mut self, x: f32, y: f32) {
        let area = self.preview.pdf.area;
        let scroll = if y < area.y {
            -(area.y - y).min(DRAG_SCROLL)
        } else if y > area.bottom() {
            (y - area.bottom()).min(DRAG_SCROLL)
        } else {
            0.0
        };
        let pdf = &mut self.preview.pdf;
        if scroll != 0.0 {
            pdf.scroll = (pdf.scroll + scroll).clamp(0.0, pdf.max_scroll());
        }
        let y = y.clamp(area.y, (area.bottom() - 1.0).max(area.y));
        let Some((here, text)) = pdf.boundary_at(x, y) else {
            self.request_redraw();
            return;
        };
        let Some((anchor, _)) = pdf.selection else {
            return;
        };
        pdf.selection = Some(match pdf.drag_unit {
            // 按词、按行扩展：保持起始的词或行整个选中。
            Some((count, (start, end))) => {
                let glyph = here.1.min(text.len().saturating_sub(1));
                let unit = match count {
                    2 => text.word_at(glyph),
                    _ => text.line_at(glyph),
                };
                let (from, to) = ((here.0, unit.0), (here.0, unit.1));
                if from < start {
                    (end, from)
                } else {
                    (start, to.max(end))
                }
            }
            None => (anchor, here),
        });
        self.request_redraw();
    }

    /// 松开鼠标结束拖动选择：没有选中任何文字（单击）时清除选择。
    pub(in crate::app) fn finish_pdf_text_drag(&mut self) {
        let pdf = &mut self.preview.pdf;
        pdf.drag_unit = None;
        if pdf.selected().is_none() {
            pdf.selection = None;
        }
    }

    /// 选中整份 PDF 的文字。
    pub(in crate::app) fn select_all_pdf_text(&mut self) {
        let pdf = &mut self.preview.pdf;
        let Some(Ok(pages)) = pdf.pages.as_ref() else {
            return;
        };
        let last = pages.len().saturating_sub(1);
        // 最后一页的字形个数还不知道时取一个足够大的边界，复制时按实际的个数截断。
        let end = pdf.text.get(&last).map_or(usize::MAX, |t| t.len());
        pdf.selection = Some(((0, 0), (last, end)));
        self.request_redraw();
    }

    /// 复制选中的文字。有页的文字还没取出时先请求，齐全后再复制。
    pub(in crate::app) fn copy_pdf_text(&mut self) {
        let missing = self.preview.pdf.missing_text();
        if !missing.is_empty() {
            self.preview.pdf.copy_pending = true;
            self.request_pdf_text(missing);
            return;
        }
        let Some(text) = self.preview.pdf.selected_text() else {
            return;
        };
        self.set_clipboard(text, false);
        self.flash(t!("editor-selection-copied"));
    }
}

/// 为 `pdf` 启动文字线程，返回向它请求页的通道；没有打开文件时为 `None`。
///
/// 远端主机上的文件和 Windows 上读进内存的文件用渲染线程读到的内容；其余的在线程中读一次。线程
/// 在请求的通道关闭（重新打开、换文档）时结束。
fn start_text_thread(
    pdf: &PdfPreview,
    proxy: Option<crate::winc::WindowProxy>,
) -> Option<mpsc::Sender<usize>> {
    let path = pdf.path.clone()?;
    let bytes = pdf.bytes.clone();
    let (generation, sender) = (pdf.generation, pdf.sender.clone());
    let (requests, queue) = mpsc::channel::<usize>();
    let spawned = std::thread::Builder::new()
        .name("winc-pdf-text".to_owned())
        .stack_size(TEXT_STACK)
        .spawn(move || {
            let bytes = match bytes {
                Some(bytes) => bytes,
                None => match winc_preview::pdf::read(&path) {
                    Ok(bytes) => Arc::new(bytes),
                    Err(_) => return,
                },
            };
            let document = TextDocument::new(bytes);
            for page in queue {
                let text = document.as_ref().and_then(|d| d.page(page)).map(Arc::new);
                if sender.send(Done::Text(generation, page, text)).is_err() {
                    return;
                }
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(UserEvent::ImageReady);
                }
            }
        });
    spawned.ok().map(|_| requests)
}
