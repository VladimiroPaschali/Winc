//! 插件页面的绘制：节点按布局分块，只绘制与可视范围相交的块中的行。标签中的页面画在编辑区，
//! 侧栏页面画在侧栏标题行以下。
//!
//! 标签中的页面在进程退出后的说明页和重新启动按钮由编辑区的占位页绘制。

mod code_cell;
mod controls;
mod document;
mod media;
mod rich;
mod tabs;
mod typeset;

use crate::plugin_page::FieldPaint;

use crate::app::plugins::page_images::ImageId;
use crate::app::plugins::pages::MediaSource;
use std::collections::HashMap;
use std::sync::Arc;
use winc_typeset::ImageSlot;

use winc_editor::DocumentId;
use winc_typeset::{LaidBlock, Memo};

use super::*;
use crate::app::Focus;
use crate::app::plugins::page_input::{HitKind, PageDrop, PageHit};
use crate::app::plugins::pages::{LinkTarget, PageField, PageState, Reveal, Tone};
use crate::plugin_page::{
    BUTTON_H, CodeLines, LIST_GAP, LIST_MARKER_GAP, LayoutKey, ListItem, PROGRESS_H, PageBars,
    PageLayout, PageMeasure, PageRow, RowKind, TypesetJob, code_line, code_size, heading_line,
    heading_size, page_column, text_line,
};

/// 多行输入框显示的最少和最多行数，文字折行后的行数在这个范围内时框随之长高。
const FIELD_LINES: (usize, usize) = (3, 12);
/// 多行输入框中文字到框上下边缘的距离（逻辑像素）。
const FIELD_PAD: f32 = 2.0;
/// 容器内的控件的焦点环可以超出容器绘制范围的距离（逻辑像素）。
const FOCUS_BLEED: f32 = 4.0;

/// 绘制第 `index` 个标签中的插件页面：进程启动中时提示正在启动，有内容时绘制内容。
///
/// 进程已退出的页面不在这里绘制，调用方改用占位页。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, index: usize) {
    let area = app.layout.editor;
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let doc = app.editor.documents[index].id;
    frame.surface(area, app.palette.editor_bg);
    match app.plugin_page(doc).map(|page| &page.state) {
        Some(PageState::Starting) => draw_starting(app, frame, doc, area),
        Some(PageState::Ready(_)) => draw_ready(app, frame, doc, area),
        _ => {}
    }
}

/// 在侧栏中绘制正在显示的插件页面：进程启动中时提示正在启动，有内容时绘制内容，进程已退出时
/// 绘制原因和重新启动按钮。
pub(in crate::view) fn draw_sidebar(app: &mut App, frame: &mut Frame<'_>) {
    let area = app.sidebar_page_area();
    let Some(doc) = app.shown_sidebar_page() else {
        return;
    };
    draw_panel(app, frame, doc, area);
}

/// 绘制编辑区右边的面板：卡片底色，以及正在显示的插件页面。
pub(in crate::view) fn draw_plugin_panel(app: &mut App, frame: &mut Frame<'_>) {
    let card = app.layout.plugin_panel;
    if card.w <= 0.0 || card.h <= 0.0 {
        return;
    }
    frame.surface(card, app.palette.editor_bg);
    let area = app.panel_page_area();
    if let Some(doc) = app.shown_panel_page() {
        draw_panel(app, frame, doc, area);
    }
}

/// 预览、侧栏和面板共用页面布局和进程状态。
pub(in crate::view) fn draw_panel(
    app: &mut App,
    frame: &mut Frame<'_>,
    doc: DocumentId,
    area: Rect,
) {
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let shown = match app.plugin_page(doc).map(|page| &page.state) {
        Some(PageState::Starting) => Err(None),
        Some(PageState::Failed(message)) => Err(Some(message.clone())),
        Some(PageState::Ready(_)) => Ok(()),
        None => return,
    };
    match shown {
        Ok(()) => draw_ready(app, frame, doc, area),
        Err(None) => draw_starting(app, frame, doc, area),
        Err(Some(message)) => draw_failed(app, frame, doc, message, area),
    }
}

/// 同一失败说明在不同宽度的窗格间复用，原文或显示参数改变时重新截短。
pub(super) fn failure_label(
    app: &mut App,
    frame: &mut Frame<'_>,
    doc: DocumentId,
    message: Arc<str>,
    width: f32,
) -> Arc<str> {
    let size = app.fonts.ui;
    let key = [width, size, frame.scale()];
    let Some(page) = app.plugin_page_mut(doc) else {
        return message;
    };
    let cache = page.view.failure.get_or_insert_with(Default::default);
    if !Arc::ptr_eq(&cache.message, &message) {
        cache.message = message.clone();
        cache.labels.clear();
    }
    if let Some((_, label)) = cache.labels.iter().find(|(k, _)| *k == key) {
        return label.clone();
    }
    let label = match ellipsize(frame, &message, size, width) {
        Cow::Borrowed(_) => message,
        Cow::Owned(s) => Arc::from(s),
    };
    if cache.labels.len() == 8 {
        cache.labels.remove(0);
    }
    cache.labels.push((key, label.clone()));
    label
}

/// 在 `area` 中绘制进程已退出的侧栏页面 `doc`：淡色的原因 `message` 和重新启动按钮。
fn draw_failed(
    app: &mut App,
    frame: &mut Frame<'_>,
    doc: DocumentId,
    message: Arc<str>,
    area: Rect,
) {
    let (left, width, pad) = page_column(area, false);
    let message = failure_label(app, frame, doc, message, width);
    let row = Rect::new(left, area.y + pad, width, 20.0);
    ui_text(
        frame,
        app,
        left,
        row,
        &message,
        app.palette.text_muted,
        area,
    );
    let label = t!("editor-page-restart");
    let w = (frame.measure(Font::ui(app.fonts.ui), label) + 2.0 * DIALOG_BUTTON_PAD).min(width);
    let rect = Rect::new(left, row.bottom() + 8.0, w, BUTTON_H);
    let hovered = app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len());
    draw_action_button(app, frame, rect, label, ButtonRole::Normal, true, hovered);
    static RESTART: std::sync::LazyLock<Arc<str>> = std::sync::LazyLock::new(|| Arc::from(""));
    push_hit(
        app,
        (rect, area),
        doc,
        Arc::clone(&RESTART),
        HitKind::Button,
    );
}

/// 在页面中央绘制启动说明，按窗格宽度复用截短结果。
fn draw_starting(app: &mut App, frame: &mut Frame<'_>, doc: DocumentId, area: Rect) {
    let Some(page) = app.plugin_page(doc) else {
        return;
    };
    let locale = winc_i18n::locale().index();
    let name = app.plugin_name_ref(&page.plugin);
    let message = if let Some((lang, old, label)) = &page.view.starting
        && *lang == locale
        && name == old
    {
        label.clone()
    } else {
        let label: Arc<str> = t!("editor-page-starting", name = name).into();
        let entry = (locale, name.to_owned(), label.clone());
        if let Some(page) = app.plugin_page_mut(doc) {
            page.view.starting = Some(entry);
        }
        label
    };
    let message = failure_label(app, frame, doc, message, (area.w - 48.).max(0.));
    let w = frame.measure(Font::ui(app.fonts.ui), &message);
    let row = Rect::new(
        area.x,
        (area.y + (area.h - 20.0) / 2.0).round(),
        area.w,
        20.0,
    );
    let x = (area.x + (area.w - w) / 2.0).round();
    ui_text(frame, app, x, row, &message, app.palette.text_muted, area);
}

/// 记下本帧页面 `doc` 上一个命中范围 `rect`（裁剪到 `area`）。
fn push_hit(
    app: &mut App,
    (rect, area): (Rect, Rect),
    doc: DocumentId,
    id: Arc<str>,
    kind: HitKind,
) {
    let hit = PageHit {
        stamp: app.page_hit_stamp(doc),
        doc,
        id,
        url: None,
        kind,
        tip: None,
    };
    app.hits.plugin_page.push((rect.intersect(area), hit));
}

/// 记下本帧页面 `doc` 上接收放下的文件的节点 `id` 的可见范围 `rect`（裁剪到 `area`）。
fn push_drop(app: &mut App, (rect, area): (Rect, Rect), doc: DocumentId, id: Arc<str>) {
    let stamp = app.page_hit_stamp(doc);
    let rect = rect.intersect(area);
    if rect.w > 0.0 && rect.h > 0.0 {
        let drop = PageDrop {
            doc,
            stamp,
            id,
            rect,
        };
        app.hits.page_drops.push(drop);
    }
}

/// 指针是否停在页面可点击容器的可见范围 `rect` 内。容器内的控件命中时也算在容器上。
fn region_hovered(app: &App, rect: Rect) -> bool {
    let (x, y) = app.mouse_position();
    matches!(app.pointer.hover, Hover::PluginPage(_)) && rect.contains(x, y)
}

/// 排版时量取文字和多行输入框：输入框已从页面中取出，折好的行留给绘制使用。
struct Measurer<'a, 'f> {
    app: &'a App,
    doc: DocumentId,
    images: HashMap<ImageId, MediaSource>,
    frame: &'a mut Frame<'f>,
    inputs: &'a mut [crate::app::plugins::pages::Slot],
    /// 键盘输入所在的输入框。
    typing: Option<&'a str>,
    reveal: Option<Arc<str>>,
    resident: &'a mut Vec<Arc<str>>,
    room: &'a mut usize,
    background: bool,
    /// 页面的底色。
    base: Color,
    /// 各输入框的绘制缓存。
    wraps: &'a mut HashMap<String, FieldPaint>,
}

impl PageMeasure for Measurer<'_, '_> {
    fn text(&mut self, font: Font, text: &str) -> f32 {
        self.frame.measure(font, text)
    }

    fn field(&mut self, id: &str, width: f32) -> f32 {
        let room = (width - 2.0 * DIALOG_FIELD_INSET).max(1.0);
        let Some(cache) = self.wraps.get_mut(id) else {
            return 0.0;
        };
        let Some(input) = self.inputs.get_mut(cache.index) else {
            return 0.0;
        };
        let focused = self.typing == Some(id);
        if (focused || self.reveal.as_deref() == Some(id))
            && cache.reserve(input, &self.app.ime.field_preedit, self.room)
        {
            if self.resident.iter().all(|v| &**v != id) {
                self.resident.push(Arc::from(id));
            }
            let height = cache.with_view(input, self.background, |cache, input| {
                cache.measure(self.app, self.frame, room, input, focused, Some(true))
            });
            *self.room = self.room.saturating_sub(cache.bytes());
            return height;
        }
        cache.measure(self.app, self.frame, room, input, false, None)
    }

    fn asset(&self, name: &str) -> Option<u64> {
        self.app.page_asset(self.doc, name).map(|blob| blob.hash)
    }

    fn image(&mut self, source: &MediaSource) -> (Option<(f32, f32)>, bool) {
        let Some(path) = self.app.page_image_id(self.doc, source) else {
            return (None, false);
        };
        let slot = self
            .app
            .page_image_slots()
            .and_then(|slots| slots.get(&path));
        self.images.insert(path, source.clone());
        match slot {
            Some(ImageSlot::Ready {
                width,
                height,
                density,
                ..
            }) => {
                let d = (*density).max(1) as f32;
                (
                    Some(((*width as f32 / d).max(1.0), (*height as f32 / d).max(1.0))),
                    false,
                )
            }
            Some(ImageSlot::Failed) => (None, true),
            _ => (None, false),
        }
    }

    fn take_images(&mut self) -> HashMap<ImageId, MediaSource> {
        std::mem::take(&mut self.images)
    }

    fn typeset(&mut self, job: &TypesetJob<'_>, memo: &mut Memo) -> Vec<LaidBlock> {
        typeset::lay(self, job, memo)
    }
}

/// 绘制各行时共用的状态。
struct RowPaint {
    doc: DocumentId,
    stamp: (u64, u64, u64, u32),
    controls: crate::app::plugins::pages::controls::Controls,
    labels: HashMap<u32, HashMap<String, String>>,
    readouts: HashMap<Arc<str>, (crate::app::plugins::pages::controls::Thumbs, String)>,
    /// 正文列的左边。
    left: f32,
    /// 绘制范围。
    area: Rect,
    /// 焦点环的绘制范围：容器的绘制范围在内容未被滚走的几侧向外扩出 [`FOCUS_BLEED`]，
    /// 使贴着容器边缘的控件的焦点环完整。
    ring: Rect,
    /// 显示焦点的节点的焦点键。
    focus: Option<String>,
    /// 键盘输入所在的输入框。
    typing: Option<String>,
    /// 输入框与绘制缓存。
    inputs: Vec<crate::app::plugins::pages::Slot>,
    wraps: HashMap<String, FieldPaint>,
    resident: Vec<Arc<str>>,
    room: usize,
    /// 绘制到焦点所在的输入框前，其他行不能使用这部分空间。
    editing_room: usize,
    background: bool,
    /// 页面的底色。
    base: Color,
    bars: PageBars,
    selecting: bool,
    mark: Option<std::ops::Range<usize>>,
    save_offsets: bool,
    /// 比正文列宽的表格的横向滚动位置。
    hscroll: HashMap<(u64, u16), f32>,
    /// 排好的内容中看得见的项，每个排好的内容借用一次。
    shown: Vec<u32>,
}

/// 同一布局的字号固定，截短后保留结果，避免滚动时重复分割字素。
fn clipped<'a>(
    labels: &'a mut HashMap<u32, HashMap<String, String>>,
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    width: f32,
) -> &'a str {
    if text.is_empty() || frame.measure(Font::ui(size), text) <= width {
        return text;
    }
    let at_width = labels.entry(width.to_bits()).or_default();
    if !at_width.contains_key(text) {
        at_width.insert(
            text.to_owned(),
            ellipsize(frame, text, size, width).into_owned(),
        );
    }
    &at_width[text]
}

impl RowPaint {
    fn highlight(
        &self,
        frame: &mut Frame<'_>,
        (font, text, start): (Font, &str, usize),
        band: Rect,
        clip: Rect,
        color: Color,
    ) {
        let Some(range) = &self.mark else { return };
        if text.is_empty() && range.contains(&start) {
            let blank = Rect::new(band.x, band.y, font.size * 0.5, band.h);
            frame.rect(blank.intersect(clip), color);
            return;
        }
        let a = range.start.saturating_sub(start);
        let b = range.end.saturating_sub(start).min(text.len());
        if a >= b {
            return;
        }
        let dir = cpui_render::Direction::of(text);
        let left = frame.caret_x(font, text, dir, a);
        let right = frame.caret_x(font, text, dir, b);
        let rect = Rect::new(
            band.x + left.min(right),
            band.y,
            (right - left).abs(),
            band.h,
        );
        frame.rect(rect.intersect(clip), color);
    }

    /// 焦点键为 `key` 的节点是否显示焦点。
    fn focused(&self, key: &str) -> bool {
        self.focus.as_deref() == Some(key)
    }

    /// 表格 `key` 的横向滚动位置，限制在 `0..=max` 内。
    fn scrolled(&self, key: (u64, u16), max: f32) -> f32 {
        self.hscroll
            .get(&key)
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, max)
    }
}

/// 在 `area` 中绘制插件发来的内容，内容比 `area` 高时按页面的滚动位置绘制。
fn draw_ready(app: &mut App, frame: &mut Frame<'_>, doc: DocumentId, area: Rect) {
    let size = app.fonts.ui;
    let font = [size, app.metrics.ui.cap_height];
    let typing = app.focus == Focus::PageField && app.keyboard_page() == Some(doc);
    let focused = app.focus == app.page_home_focus(doc);
    let (pane, background) = app.page_layout_target(doc);
    let primary = background.is_none()
        || !app
            .editor
            .panes
            .others
            .iter()
            .any(|p| p.active == Some(doc));
    let mut cached = app.preview.pages.take(doc, background);
    let priority = typing
        || app
            .plugin_page(doc)
            .is_some_and(|page| page.view.reveal.is_some());
    let (mut room, reserve) = app.preview.pages.field_room(cached.as_mut(), priority);
    let Some(page) = app.plugin_page_mut(doc) else {
        return;
    };
    let PageState::Ready(tree) = &page.state else {
        return;
    };
    let (tree, sidebar) = (Arc::clone(tree), page.sidebar || page.section);
    let (left, width, pad) = page_column(area, tree.wide);
    let mut bars = cached
        .as_mut()
        .map(|old| std::mem::take(&mut old.bars))
        .unwrap_or_default();
    let selecting = page
        .view
        .selection
        .as_ref()
        .is_some_and(|s| !s.range().is_empty());
    let mut view = std::mem::take(&mut page.view);
    if !page.controls.patches.is_empty() || !view.picks.is_empty() {
        view.sync_picks(&page.controls.patches);
    }
    let previous_scroll = page.scroll;
    let mut focus = focused.then(|| page.focus.take()).flatten();
    let mut typing = typing.then(|| page.focus.take()).flatten();
    let mut inputs = std::mem::take(&mut page.inputs);
    bars.begin(app);
    let hscroll = std::mem::take(&mut view.hscroll);
    let mut wraps = cached
        .as_mut()
        .map(|old| std::mem::take(&mut old.wraps))
        .unwrap_or_default();
    if cached
        .as_ref()
        .is_none_or(|old| old.key.revision != tree.revision)
    {
        for (index, input) in inputs.iter().enumerate() {
            wraps.entry(input.id.clone()).or_default().index = index;
        }
        wraps.retain(|id, cache| inputs.get(cache.index).is_some_and(|input| input.id == *id));
    }
    let mut resident = cached
        .as_mut()
        .map(|l| std::mem::take(&mut l.resident))
        .unwrap_or_default();
    let base = match sidebar {
        true => app.palette.sidebar_bg,
        false => app.palette.editor_bg,
    };
    let key = LayoutKey {
        revision: tree.revision,
        view: view.revision,
        width,
        font,
        theme: winc_typeset::memo_key(|hasher| {
            use std::hash::Hash;
            (
                typeset::theme_key(&app.palette, base),
                frame.scale().to_bits(),
                app.metrics.cell.to_bits(),
            )
                .hash(hasher);
        }),
        images: app.page_assets_revision(doc),
        height: (tree.roots.iter())
            .any(|node| {
                matches!(
                    node.kind,
                    crate::app::plugins::pages::NodeKind::Box { grow: true, .. }
                )
            })
            .then(|| (area.h - 2.0 * pad).max(0.0)),
    };
    let mut measure = Measurer {
        doc,
        images: HashMap::new(),
        app,
        frame,
        inputs: &mut inputs,
        typing: typing.as_deref(),
        reveal: view.reveal.as_deref().map(Arc::from),
        resident: &mut resident,
        room: &mut room,
        background: background.is_some(),
        base,
        wraps: &mut wraps,
    };
    // 多行输入框的高度随文字变化，按排版时的宽度核对。代码框沿用未失效的折行。
    if let Some(old) = &mut cached {
        old.refresh_assets(key.images, &measure);
    }
    let mut unchanged = true;
    let mut previous = None;
    if let Some(old) = &mut cached
        && old.key == key
    {
        previous = old.typing.take();
        if old.edit != view.edit.0 && old.edit + 1 != view.edit.0 {
            unchanged = false;
        }
        let edited = (old.edit != view.edit.0)
            .then_some(view.edit.1.as_deref())
            .flatten();
        for id in [
            previous.as_deref(),
            edited,
            typing.as_deref(),
            view.reveal.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some((_, room, _, _, _, h)) = measure.wraps.get(id).and_then(|c| c.measured) {
                unchanged &= measure.field(id, room + 2.0 * DIALOG_FIELD_INSET) == h;
            }
        }
    }
    let mut rebuilt = false;
    let mut layout = match cached {
        Some(layout) if !layout.pending && layout.key == key && (unchanged || layout.too_large) => {
            layout
        }
        old => {
            rebuilt = true;
            if primary
                && let Some(old) = &old
                && (old.key.revision != key.revision
                    || old.key.images != key.images
                    || old.key == key)
                && !app.page_scrolling(&view)
            {
                old.remember(
                    &mut view,
                    previous_scroll,
                    typing.as_deref().or(focus.as_deref()),
                );
            }
            let mut layout = PageLayout::new(doc, (&tree, &view), key, old, &mut measure);
            if inputs.is_empty() {
                app.preview.pages.share_geometry(&mut layout);
            }
            layout
        }
    };
    if layout.pending {
        app.request_redraw();
    }
    layout.pane = pane;
    layout.background = background;
    layout.edit = view.edit.0;
    if background.is_none()
        && let Some(Reveal::Field(id, _)) = &view.reveal
        && (layout.placed(&tree, id) || !layout.pending)
        && !wraps.get(id).is_some_and(FieldPaint::wrapping)
    {
        let placed = layout.placed(&tree, id);
        let Some(page) = app.plugin_page_mut(doc) else {
            return;
        };
        page.view = view;
        page.inputs = inputs;
        if let Some(saved) = focus.take().or(typing.take()) {
            page.focus = Some(saved);
        }
        if placed {
            app.apply_page_focus(doc);
        } else {
            page.view.reveal = None;
        }
        let editing = app.focus == Focus::PageField && app.keyboard_page() == Some(doc);
        let Some(page) = app.plugin_page_mut(doc) else {
            return;
        };
        inputs = std::mem::take(&mut page.inputs);
        view = std::mem::take(&mut page.view);
        if editing {
            typing = page.focus.take();
        } else if focused {
            focus = page.focus.take();
        }
    }
    layout.typing = if previous.as_deref() == typing.as_deref() {
        previous
    } else {
        typing.as_deref().map(Arc::from)
    };
    app.page_image_layout(&layout, rebuilt);
    layout.max_scroll = (layout.display_height() + 2.0 * pad - area.h).max(0.0);
    if key.height.is_some() && layout.max_scroll < 0.01 {
        layout.max_scroll = 0.0;
    }
    layout.viewport = (area.h, pad);
    if rebuilt && !view.anchors.is_empty() && app.page_scrolling(&view) {
        view.anchors.clear();
    }
    let mut controls = Default::default();
    let scroll = match app.plugin_page_mut(doc) {
        Some(page) => {
            page.view = view;
            if primary {
                if rebuilt && !layout.pending && !page.view.anchors.is_empty() {
                    layout.restore(page);
                }
                let mut followed = None;
                if let Some(id) = typing.as_deref()
                    && let Some(cache) = wraps.get_mut(id)
                    && let Some(input) = inputs.get(cache.index)
                    && input.field.is_multiline()
                    && layout.placed(&tree, id)
                {
                    let field = &input.field;
                    let stamp = (input.revision, field.caret(), field.caret_upstream());
                    if field.caret() <= cache.lines.as_ref().map_or(0, |lines| lines.wrap.end)
                        && cache.follow.replace(stamp) != Some(stamp)
                    {
                        followed = Some(id);
                    }
                }
                let target = match &page.view.reveal {
                    Some(Reveal::Node(id))
                        if (!layout.pending || layout.placed(&tree, id))
                            && !wraps.get(id).is_some_and(FieldPaint::wrapping) =>
                    {
                        page.view.reveal.take()
                    }
                    _ => None,
                };
                if let Some(id) = target.as_deref().or(followed) {
                    let caret = wraps
                        .get(id)
                        .and_then(|cache| cache.reveal_caret(inputs.get_mut(cache.index)?));
                    page.view.anchors.clear();
                    layout.reveal(page, id, caret, (area.h, pad));
                }
            }
            controls = std::mem::take(&mut page.controls);
            let scroll = page.scroll.clamp(0.0, layout.max_scroll);
            if primary && !layout.pending {
                page.scroll = scroll;
            }
            scroll
        }
        None => 0.0,
    };
    if primary && !layout.pending {
        app.page_scroll_state(doc, layout.max_scroll - scroll <= area.h, &mut bars);
    }
    let thumb = bars.show(app, None, area, area, scroll, layout.max_scroll);
    // 滚动位置取整到物理像素，触控板的小数位移不使文字逐帧模糊。
    let scroll = (scroll * frame.scale()).round() / frame.scale();
    let top = area.y + pad - scroll;
    layout.placement = (left, area.y + pad, frame.scale());
    let editing_room = typing.as_ref().map_or(0, |_| room.min(reserve));
    let mut paint = RowPaint {
        selecting,
        mark: None,
        doc,
        stamp: app.page_hit_stamp(doc),
        bars,
        save_offsets: primary && !layout.pending,
        controls,
        labels: std::mem::take(&mut layout.labels),
        readouts: std::mem::take(&mut layout.readouts),
        left,
        area,
        ring: area,
        focus,
        typing,
        inputs,
        wraps,
        resident,
        room: room - editing_room,
        editing_room,
        background: background.is_some(),
        base,
        hscroll,
        shown: std::mem::take(&mut layout.shown),
    };
    if layout.too_large {
        ui_text(
            frame,
            app,
            area.x + 8.,
            area,
            t!("plugin-layout-limit"),
            app.palette.error,
            area,
        );
    }
    let blocks = layout.display_blocks();
    let first = blocks.partition_point(|block| top + block.y + block.laid.h <= area.y);
    for block in &blocks[first..] {
        let y = top + block.y;
        if y >= area.bottom() {
            break;
        }
        block.laid.visible(area.y - y, area.bottom() - y, |row| {
            draw_row(app, frame, &mut paint, row, y + row.y, &block.laid.images);
        });
    }
    if let Some((thumb, look)) = thumb {
        draw_thumb(frame, &app.palette, thumb, look);
    }
    paint.bars.finish();
    layout.bars = paint.bars;
    layout.resident = paint.resident;
    if let Some(page) = app.plugin_page_mut(doc) {
        page.controls = paint.controls;
        page.inputs = paint.inputs;
        page.view.hscroll = paint.hscroll;
        if let Some(focus) = paint.focus.or(paint.typing) {
            page.focus = Some(focus);
        }
    }
    layout.labels = paint.labels;
    layout.readouts = paint.readouts;
    layout.wraps = paint.wraps;
    layout.shown = paint.shown;
    if rebuilt && !layout.pending && background.is_none() {
        typeset::prune(app, doc, &layout);
    }
    app.preview.pages.put(layout);
}

/// 在 `place` 返回的中心坐标处按 16×16 逻辑像素居中绘制着色后的插件图标，图标尚未就绪时返回 `false`。
pub(super) fn draw_coloured_icon(
    app: &App,
    frame: &mut Frame<'_>,
    icon: &crate::app::plugins::pages::ButtonImage,
    ink: Color,
    clip: Rect,
    place: impl FnOnce(&mut Frame<'_>) -> (f32, f32),
) -> bool {
    let edge = (16.0 * frame.scale()).round().max(1.0) as u32;
    let Some(pixels) = icon.coloured(app, edge, ink) else {
        return false;
    };
    let (cx, cy) = place(frame);
    let scale = 16.0 / pixels.width.max(pixels.height).max(1) as f32;
    let (w, h) = (pixels.width as f32 * scale, pixels.height as f32 * scale);
    let dest = Rect::new(cx - w / 2.0, cy - h / 2.0, w, h);
    frame.pixels_scaled(dest, pixels.width, pixels.height, &pixels.rgba, clip);
    true
}

/// 绘制上沿在 `y` 处的一行 `row`。
fn draw_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    row: &PageRow,
    y: f32,
    images: &HashMap<ImageId, MediaSource>,
) {
    let (size, area, doc) = (app.fonts.ui, paint.area, paint.doc);
    let (x, color) = (paint.left + row.x, app.palette.text);
    let rect = Rect::new(x, y, row.w, row.h);
    // 横排的容器中各行并排，文字裁剪到自己的宽度，两侧留出字形伸出的余量。
    let clip = Rect::new(x - 2.0, area.y, row.w + 4.0, area.h).intersect(area);
    if paint.selecting {
        paint.mark = app.plugin_page(doc).and_then(|page| row.selected(page));
    }
    match &row.kind {
        RowKind::DocumentView(id, spec) => document::draw(app, frame, paint, id, spec, rect),
        RowKind::Activation(id) => {
            if paint.focused(id) {
                let ring = rect.inset(-2.0, -2.0);
                super::dialog::focus_outline(
                    frame,
                    ring,
                    RADIUS_ROW + 2.0,
                    app.palette.accent,
                    paint.ring,
                );
            }
        }
        RowKind::Container {
            end,
            card,
            key,
            pad,
            backdrop,
            content,
            click,
            drop,
            selected,
            ..
        } => {
            let base = paint.base;
            if let Some(selected) = card {
                let p = &app.palette;
                paint.base = base.mix(p.text, if p.dark { 0.05 } else { 0.035 });
                let border = if *selected { p.accent } else { p.popup_border };
                frame.rect_clipped(rect, 8.0, paint.base, area);
                frame.stroke_rounded(rect, 8.0, cpui_render::StrokeStyle::new(1.0), border, area);
            }
            let radius = if card.is_some() { 8.0 } else { RADIUS_ROW };
            if *selected {
                frame.rect_clipped(rect, radius, app.palette.selected, area);
            }
            if click.is_some() && region_hovered(app, rect.intersect(area)) {
                frame.rect_clipped(rect, radius, app.palette.hover, area);
            }
            if let Some((source, (w, h))) = backdrop {
                let picture = Rect::new(
                    rect.x + (rect.w - w) / 2.0,
                    rect.y + (rect.h - h) / 2.0,
                    *w,
                    *h,
                );
                media::pixels(
                    app,
                    frame,
                    (doc, source),
                    picture,
                    rect.intersect(area),
                    true,
                );
            }
            let track = rect.inset(0.0, *pad);
            let max = (content.h - track.h).max(0.0);
            let offset = key
                .as_ref()
                .and_then(|key| {
                    let offsets = &mut app.plugin_page_mut(doc)?.view.offsets;
                    let saved = offsets.get_mut(key)?;
                    let offset = saved.clamp(0.0, max);
                    if paint.save_offsets {
                        if *end && offset == max {
                            offsets.remove(key);
                        } else {
                            *saved = offset;
                        }
                    }
                    Some(offset)
                })
                .unwrap_or(if *end { max } else { 0.0 });
            let top = track.y - (offset * frame.scale()).round() / frame.scale();
            let clip = track.intersect(area);
            // 内容在起点或终点时，该侧之外没有被滚走的行，可以让焦点环向外多画一圈。
            let (above, below) = (offset <= 0.0, offset >= max);
            let bleed = |on: bool| if on { FOCUS_BLEED } else { 0.0 };
            let ring = Rect::new(
                clip.x - FOCUS_BLEED,
                clip.y - bleed(above),
                clip.w + 2.0 * FOCUS_BLEED,
                clip.h + bleed(above) + bleed(below),
            )
            .intersect(paint.ring);
            let outer = std::mem::replace(&mut paint.ring, ring);
            paint.area = clip;
            frame.within(ring, |frame| {
                content.visible(clip.y - top, clip.bottom() - top, |child| {
                    draw_row(app, frame, paint, child, top + child.y, images);
                });
                if let Some(key) = key
                    && let Some((thumb, look)) =
                        paint
                            .bars
                            .show(app, Some((key, *end)), track, clip, offset, max)
                {
                    draw_thumb(frame, &app.palette, thumb, look);
                }
            });
            paint.area = area;
            paint.ring = outer;
            paint.base = base;
            if let Some(id) = click {
                push_hit(app, (rect, area), doc, Arc::clone(id), HitKind::Region);
            }
            if let Some(id) = drop {
                push_drop(app, (rect, area), doc, Arc::clone(id));
            }
        }
        RowKind::Heading(lines) => {
            let font = Font::ui(heading_size(size)).bold();
            draw_lines(
                app,
                frame,
                (lines.iter().map(|(_, text)| text), font, heading_line(size)),
                (x, y),
                color,
                clip,
            );
        }
        RowKind::Text(lines) | RowKind::Muted(lines) => {
            let (font, line) = (Font::ui(size), text_line(size));
            let ink = if matches!(row.kind, RowKind::Muted(_)) {
                app.palette.text_muted
            } else {
                color
            };
            let first = ((clip.y - y) / line).floor().max(0.0) as usize;
            for (i, (start, text)) in lines.iter().enumerate().skip(first) {
                let band = Rect::new(x, y + i as f32 * line, clip.w, line);
                if band.y >= clip.bottom() {
                    break;
                }
                paint.highlight(
                    frame,
                    (font, text, start),
                    band,
                    clip,
                    app.palette.selection,
                );
                if !text.is_empty() {
                    frame.text(font, (x, ui_baseline(app, band, size)), text, ink, clip);
                }
            }
        }
        RowKind::Rich(lines) => rich::draw_rich(app, frame, paint, lines, rect),
        RowKind::Typeset(laid) => typeset::draw(app, frame, paint, row, (laid, y), images),
        RowKind::Media(image, scale) => {
            media::draw(app, frame, paint, image, rect, *scale);
        }
        RowKind::Anim(key, anim, width, scale) => {
            media::animation(app, frame, paint, (key, anim), rect, (*width, *scale))
        }
        RowKind::Code(runs) => draw_code(app, frame, paint, runs, rect, clip),
        RowKind::Link { lines, key, target } => {
            let accent = app.palette.accent;
            let font = Font::ui(size);
            draw_lines(
                app,
                frame,
                (lines.iter().map(|(_, text)| text), font, text_line(size)),
                (x, y),
                accent,
                clip,
            );
            if paint.focused(key) {
                let ring = rect.inset(-2.0, -2.0);
                super::dialog::focus_outline(frame, ring, RADIUS_ROW + 2.0, accent, paint.ring);
            }
            push_link(app, (rect, area), doc, target);
        }
        RowKind::List { items, indent } => {
            draw_list(app, frame, (items, *indent), (x, y), clip);
        }
        RowKind::Progress {
            permille,
            caption,
            tone,
        } => {
            let font = Font::ui(size);
            draw_lines(
                app,
                frame,
                (caption.iter().map(|(_, text)| text), font, text_line(size)),
                (x, y),
                color,
                clip,
            );
            let track = Rect::new(x, y + row.h - PROGRESS_H, row.w, PROGRESS_H);
            let p = &app.palette;
            frame.rect_clipped(track, PROGRESS_H / 2.0, p.switch_off, area);
            let filled = (track.w * f32::from(*permille) / 1000.0).round();
            if filled > 0.0 {
                let bar = Rect::new(track.x, track.y, filled, track.h);
                let fill = tone.map_or(p.accent, |tone| tone_color(app, tone));
                frame.rect_clipped(bar, PROGRESS_H / 2.0, fill, area);
            }
        }
        RowKind::Button {
            id,
            text,
            primary,
            disabled,
            tip,
            icon,
            compact,
        } => {
            let rect = Rect::new(x, y, row.w, BUTTON_H);
            let at = app.hits.plugin_page.len();
            let hovered = !disabled && app.pointer.hover == Hover::PluginPage(at);
            let role = match primary {
                true => ButtonRole::Primary,
                false => ButtonRole::Normal,
            };
            let (fill, ink) = action_colours(&app.palette, role, !disabled, hovered);
            let button_clip = rect.intersect(area);
            let drawn = icon.as_ref().is_some_and(|icon| {
                draw_coloured_icon(app, frame, icon, ink, button_clip, |frame| {
                    frame.rect_clipped(rect, RADIUS_ROW, fill, area);
                    let (cx, cy) = center(rect);
                    let mut left = cx - 8.0;
                    if !compact {
                        let room = (rect.w - 2.0 * DIALOG_BUTTON_PAD - 22.0).max(0.0);
                        let label = clipped(&mut paint.labels, frame, text, size, room);
                        left = (cx - (frame.measure(Font::ui(size), label) + 22.0) / 2.0).round();
                        ui_text(frame, app, left + 22.0, rect, label, ink, button_clip);
                    }
                    (left + 8.0, cy)
                })
            });
            if !drawn {
                let room = (rect.w - 2.0 * DIALOG_BUTTON_PAD).max(0.0);
                let label = clipped(&mut paint.labels, frame, text, size, room);
                draw_action_button(app, frame, rect, label, role, !disabled, hovered);
            }
            if paint.focused(id) {
                let ring = rect.inset(-2.0, -2.0);
                let accent = app.palette.accent;
                let ring_area = paint.ring;
                super::dialog::focus_outline(frame, ring, RADIUS_ROW + 2.0, accent, ring_area);
            }
            let hit = PageHit {
                stamp: app.page_hit_stamp(doc),
                doc,
                id: Arc::clone(id),
                url: None,
                kind: if *disabled {
                    HitKind::Inert
                } else {
                    HitKind::Button
                },
                tip: tip.clone(),
            };
            app.hits.plugin_page.push((rect.intersect(area), hit));
        }
        RowKind::Control { .. } => controls::draw(app, frame, paint, &row.kind, rect),
        RowKind::Input {
            id,
            placeholder,
            caption,
            label,
            images,
        } => {
            let rect = controls::label(app, frame, paint, caption, *label, rect);
            if *images && !caption.disabled {
                push_drop(app, (rect, area), doc, Arc::clone(id));
            }
            let focused = !caption.disabled && paint.typing.as_deref() == Some(&**id);
            if let Some(cache) = paint.wraps.get_mut(&**id)
                && let Some(input) = paint.inputs.get_mut(cache.index)
            {
                if !focused
                    && input.field.is_multiline()
                    && rect.inset(0.0, FIELD_PAD).intersect(area).h <= 0.0
                {
                    frame.within(area, |frame| {
                        field_box(app, frame, rect, app.palette.editor_bg, false, false)
                    });
                    return;
                }
                let preedit = if focused {
                    app.ime.field_preedit.as_str()
                } else {
                    ""
                };
                if focused {
                    paint.room += std::mem::take(&mut paint.editing_room);
                }
                if !cache.reserve(input, preedit, &mut paint.room) {
                    let label = if caption.disabled {
                        t!("plugin-page-field-deferred")
                    } else {
                        t!("plugin-page-field-show")
                    };
                    frame.within(area, |frame| {
                        field_box(app, frame, rect, app.palette.editor_bg, false, false);
                        let text = rect.inset(DIALOG_FIELD_INSET, 0.0);
                        ui_text(frame, app, text.x, text, label, app.palette.text_dim, text);
                    });
                    let pane = paint.background.then_some(app.editor.panes.focused);
                    controls::hit(app, paint, caption, id, rect, HitKind::Field(pane), None);
                    return;
                }
                if !cache.used && cache.geometry.is_none() && !paint.resident.contains(id) {
                    paint.resident.push(id.clone());
                }
                cache.with_view(input, paint.background, |cache, input| {
                    if input.field.is_multiline() {
                        cache.measure(
                            app,
                            frame,
                            (rect.w - 2.0 * DIALOG_FIELD_INSET).max(1.0),
                            input,
                            focused,
                            Some(focused),
                        );
                    }
                    cache.used = true;
                    draw_input(
                        app,
                        frame,
                        (input, cache),
                        placeholder,
                        (rect, area, paint.ring),
                        focused,
                    );
                });
                paint.room = paint.room.saturating_sub(cache.bytes());
            }
            let pane = paint.background.then_some(app.editor.panes.focused);
            controls::hit(app, paint, caption, id, rect, HitKind::Field(pane), None);
            controls::dim(frame, paint, rect, caption.disabled);
        }
        RowKind::Separator => {
            let line = Rect::new(x, y.round(), row.w, 1.0).intersect(area);
            frame.rect(line, app.palette.separator);
        }
        RowKind::TabStrip { key, titles, open } => {
            tabs::draw_strip(app, frame, paint, (key, titles, *open), rect);
        }
        RowKind::AccordionHead {
            key,
            index,
            title,
            open,
            cursor,
        } => tabs::draw_head(
            app,
            frame,
            paint,
            (key, *index, title, *open, *cursor),
            rect,
        ),
    }
}

fn empty_id() -> Arc<str> {
    static EMPTY: std::sync::OnceLock<Arc<str>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(Arc::default).clone()
}

/// 记下本帧链接 `target` 的命中范围 `rect`（裁剪到 `area`）。
fn push_link(app: &mut App, (rect, area): (Rect, Rect), doc: DocumentId, target: &LinkTarget) {
    let (id, url) = match target {
        LinkTarget::Click(id) => (id.clone(), None),
        LinkTarget::Url(url) => (empty_id(), Some(url.clone())),
    };
    let hit = PageHit {
        stamp: app.page_hit_stamp(doc),
        doc,
        id,
        url,
        kind: HitKind::Link,
        tip: None,
    };
    app.hits.plugin_page.push((rect.intersect(area), hit));
}

/// 色调 `tone` 所用的颜色。
pub(super) fn tone_color(app: &App, tone: Tone) -> Color {
    let p = &app.palette;
    match tone {
        Tone::Info => p.accent,
        Tone::Success => p.git_added,
        Tone::Warning => p.warning,
        Tone::Error => p.error,
    }
}

/// 绘制输入框并更新输入法光标位置。
fn draw_input(
    app: &mut App,
    frame: &mut Frame<'_>,
    (input, cache): (&mut PageField, &mut FieldPaint),
    placeholder: &str,
    (rect, area, ring): (Rect, Rect, Rect),
    focused: bool,
) {
    frame.within(ring, |frame| {
        field_box(app, frame, rect, app.palette.editor_bg, focused, false)
    });
    let caret = frame.within(area, |frame| {
        if !input.field.is_multiline() {
            let text = rect.inset(DIALOG_FIELD_INSET, 0.0);
            return draw_form_field(app, frame, text, &mut input.field, placeholder, focused);
        }
        let text = rect.inset(DIALOG_FIELD_INSET, FIELD_PAD);
        cache.draw(app, frame, text, input, placeholder, focused)
    });
    if focused {
        app.ime.cursor = caret;
    }
}

/// 在 `rect` 内绘制代码块：圆角底色和各行着色的等宽文字，裁剪到 `area`。
fn draw_code(
    app: &App,
    frame: &mut Frame<'_>,
    paint: &RowPaint,
    runs: &CodeLines,
    rect: Rect,
    area: Rect,
) {
    let p = &app.palette;
    // 底色与 Markdown 预览中的代码块相同。
    let fill = p.text.alpha(if p.dark { 0.05 } else { 0.04 });
    frame.rect_clipped(rect, 6.0, fill, area);
    let size = app.fonts.ui;
    let (font, line) = (Font::mono(code_size(size)), code_line(size));
    let m = frame.metrics(font);
    let (x, top) = (rect.x + size, rect.y + size);
    let skipped = ((area.y - top) / line).floor().max(0.0) as usize;
    for (i, runs) in runs.iter().enumerate().skip(skipped) {
        let row = Rect::new(x, top + i as f32 * line, rect.w, line);
        if row.y >= area.bottom() {
            break;
        }
        let baseline = super::baseline_in(row, m.ascent, m.descent);
        for run in runs {
            let band = Rect::new(x + run.x, row.y, row.w, line);
            paint.highlight(frame, (font, &run.text, run.start), band, area, p.selection);
            let at = (x + run.x, baseline);
            frame.text(font, at, &run.text, p.token(run.kind), area);
        }
    }
}

/// 从 (`left`, `y`) 起绘制列表 `items`，记号一列宽 `indent`，只绘制与 `area` 相交的项。
fn draw_list(
    app: &App,
    frame: &mut Frame<'_>,
    (items, indent): (&[ListItem], f32),
    (left, y): (f32, f32),
    area: Rect,
) {
    let (size, p) = (app.fonts.ui, &app.palette);
    let (font, line) = (Font::ui(size), text_line(size));
    let mut top = y;
    for item in items {
        let h = item.lines.iter().len() as f32 * line;
        if top >= area.bottom() {
            break;
        }
        if top + h > area.y {
            let marker = std::iter::once(item.marker.as_str());
            let at = left + indent - LIST_MARKER_GAP - frame.measure(font, &item.marker);
            draw_lines(
                app,
                frame,
                (marker, font, line),
                (at, top),
                p.text_muted,
                area,
            );
            let body = (item.lines.iter().map(|(_, text)| text), font, line);
            draw_lines(app, frame, body, (left + indent, top), p.text, area);
        }
        top += h + LIST_GAP;
    }
}

/// 从 (`left`, `y`) 起逐行绘制 `lines`，每行高 `line` 逻辑像素，只绘制与 `area` 相交的行。
fn draw_lines<'a>(
    app: &App,
    frame: &mut Frame<'_>,
    (lines, font, line): (impl Iterator<Item = &'a str>, Font, f32),
    (left, y): (f32, f32),
    color: Color,
    area: Rect,
) {
    let skipped = ((area.y - y) / line).floor().max(0.0) as usize;
    for (i, text) in lines.enumerate().skip(skipped) {
        let row = Rect::new(left, y + i as f32 * line, area.w, line);
        if row.y >= area.bottom() {
            break;
        }
        if !text.is_empty() {
            let baseline = ui_baseline(app, row, font.size);
            frame.text(font, (left, baseline), text, color, area);
        }
    }
}
