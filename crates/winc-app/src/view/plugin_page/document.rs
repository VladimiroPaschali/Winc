//! 文档视图沿用页面滚动条，图块与文字标记裁剪到同一视口。

mod toolbar;
use super::*;
use crate::app::plugins::code::views::{Paint, Status};
use crate::app::plugins::pages::DocumentSpec;

/// 选区和查找标记叠在页面图块上的不透明度。
const MARK_ALPHA: f32 = 0.4;

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    id: &Arc<str>,
    spec: &DocumentSpec,
    row: Rect,
) {
    let area = if spec.height.is_none() {
        paint.area
    } else {
        row
    };
    let clip = area.intersect(paint.area);
    if clip.w <= 0. || clip.h <= 0. {
        return;
    }
    let toolbar = spec
        .tools
        .as_ref()
        .and_then(|_| app.ink_toolbar(paint.doc, id));
    let view = toolbar.as_ref().map(|(v, _)| *v);
    let area = toolbar.map_or(area, |bar| {
        toolbar::draw(app, frame, (paint.doc, id), bar, area, clip)
    });
    let clip = area.intersect(clip);
    let scale = frame.scale();
    let p = app.palette.clone();
    let state = app.paint_document(
        paint.doc,
        id,
        spec,
        (area, clip, scale),
        |r, item| match item {
            Paint::Page => {
                frame.rect_clipped(r.inset(-1., -1.), 0., p.border, clip);
                frame.rect_clipped(r, 0., Color::hex(0xffffff), clip);
            }
            Paint::Pixels(px) => {
                if (r.w * scale).round() as u32 == px.width
                    && (r.h * scale).round() as u32 == px.height
                {
                    frame.pixels((r.x, r.y), px.width, px.height, &px.rgba, clip);
                } else {
                    frame.pixels_scaled(r, px.width, px.height, &px.rgba, clip);
                }
            }
            Paint::Mark(selected, current) => {
                // 文字在图块像素里，标记用半透明色叠在上面，字形仍可辨认。
                let color = if selected {
                    p.selection.alpha(MARK_ALPHA)
                } else if current {
                    p.search_current.alpha(MARK_ALPHA)
                } else {
                    p.search_match.alpha(MARK_ALPHA)
                };
                frame.rect_clipped(r, 0., color, clip);
            }
        },
    );
    if let Some(view) = view {
        let focused = app.focus == Focus::PageField
            && app.keyboard_page() == Some(paint.doc)
            && !paint.background;
        app.paint_ink(view, frame, |app, frame, rect, clip, input, cache| {
            cache.with_view(input, paint.background, |cache, input| {
                cache.used = false;
                cache.measure(
                    app,
                    frame,
                    (rect.w - 2. * DIALOG_FIELD_INSET).max(1.),
                    input,
                    focused,
                    Some(true),
                );
                if cache.wrapping() {
                    app.request_redraw();
                }
                draw_input(app, frame, (input, cache), "", (rect, clip, clip), focused)
            })
        })
    }
    let (scroll, max, status) = state.unwrap_or((0., 0., Status::Failed));
    if !matches!(status, Status::Ready) {
        let label = if let Status::Message(ref message) = status {
            message.as_ref()
        } else if matches!(status, Status::Loading) {
            t!("plugin-view-loading")
        } else {
            t!("plugin-view-failed")
        };
        ui_text(frame, app, clip.x + 8., clip, label, p.text_dim, clip);
    }
    if app.preview_page() == Some(paint.doc) {
        app.preview_errors(paint.doc, id, |r, label| {
            frame.rect_clipped(r, 0., p.editor_bg, clip);
            ui_text_small(frame, app, r.x + 8., r, label, p.error, clip);
        });
    }
    if let Some((thumb, look)) = paint
        .bars
        .show(app, Some((id, false)), area, clip, scroll, max)
    {
        frame.within(clip, |frame| draw_thumb(frame, &p, thumb, look));
    }
}
