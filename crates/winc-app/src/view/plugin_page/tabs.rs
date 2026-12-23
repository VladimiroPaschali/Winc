//! 标签条和折叠面板标题的绘制。标题记入命中范围，点击时切换打开的子节点。

use super::*;
use crate::plugin_page::{TAB_H, TAB_PAD, TabTitle};

/// 标签条上打开的标题下方强调线的粗细（逻辑像素）。
const UNDERLINE: f32 = 2.0;
/// 折叠面板标题中展开记号所占的宽度（逻辑像素）。
const MARK_W: f32 = 24.0;

/// 在 `rect` 中绘制标签组 `key` 的标签条：各标题 `titles`，打开的标题 `open` 下方有强调线。
pub(super) fn draw_strip(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    (key, titles, open): (&Arc<str>, &[TabTitle], Option<u16>),
    rect: Rect,
) {
    let (size, area) = (app.fonts.ui, paint.area);
    let rule = Rect::new(rect.x, rect.bottom() - 1.0, rect.w, 1.0);
    frame.rect(rule.intersect(area), app.palette.separator);
    for (at, title) in titles.iter().enumerate() {
        let tab = Rect::new(rect.x + title.x, rect.y + title.y, title.w, TAB_H);
        let chosen = open == Some(at as u16);
        let hovered = app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len());
        if hovered && !chosen {
            frame.rect_clipped(tab.inset(2.0, 3.0), RADIUS_ROW, app.palette.hover, area);
        }
        let p = &app.palette;
        let color = if chosen { p.text } else { p.text_muted };
        let room = (tab.w - 2.0 * TAB_PAD).max(0.0);
        let label = clipped(&mut paint.labels, frame, &title.text, size, room);
        ui_text(frame, app, tab.x + TAB_PAD, tab, label, color, area);
        if chosen {
            let line = Rect::new(tab.x, tab.bottom() - UNDERLINE, tab.w, UNDERLINE);
            frame.rect(line.intersect(area), app.palette.accent);
            if paint.focused(key) {
                let ring = tab.inset(-1.0, 1.0);
                let accent = app.palette.accent;
                super::super::dialog::focus_outline(frame, ring, RADIUS_ROW + 2.0, accent, area);
            }
        }
        push_hit(
            app,
            (tab, area),
            paint.doc,
            Arc::clone(key),
            HitKind::Tab(at as u16),
        );
    }
}

/// 在 `rect` 中绘制折叠面板 `key` 第 `index` 个子节点的标题 `title`，`open` 为真时记号朝下。
/// `cursor` 为真且焦点在折叠面板上时显示焦点。
pub(super) fn draw_head(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    (key, index, title, open, cursor): (&Arc<str>, u16, &str, bool, bool),
    rect: Rect,
) {
    let (size, area) = (app.fonts.ui, paint.area);
    let p = &app.palette;
    let hovered = app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len());
    let fill = match hovered {
        true => p.hover,
        false => p.text.alpha(if p.dark { 0.05 } else { 0.04 }),
    };
    frame.rect_clipped(rect, RADIUS_ROW, fill, area);
    let (cx, cy) = (rect.x + MARK_W / 2.0, rect.y + rect.h / 2.0);
    let mark = match open {
        true => [(cx - 4.0, cy - 2.0), (cx + 4.0, cy - 2.0), (cx, cy + 3.0)],
        false => [(cx - 2.0, cy - 4.0), (cx - 2.0, cy + 4.0), (cx + 3.0, cy)],
    };
    frame.polygon(&mark, p.text_muted, area);
    let room = (rect.w - MARK_W - TAB_PAD).max(0.0);
    let label = clipped(&mut paint.labels, frame, title, size, room);
    ui_text(
        frame,
        app,
        rect.x + MARK_W,
        rect,
        label,
        app.palette.text,
        area,
    );
    if cursor && paint.focused(key) {
        let ring = rect.inset(-2.0, -2.0);
        let accent = app.palette.accent;
        super::super::dialog::focus_outline(frame, ring, RADIUS_ROW + 2.0, accent, area);
    }
    push_hit(
        app,
        (rect, area),
        paint.doc,
        Arc::clone(key),
        HitKind::Tab(index),
    );
}
