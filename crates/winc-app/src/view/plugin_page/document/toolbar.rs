//! 批注工具与页面按钮共用主题、悬停提示和焦点轮廓。

use super::*;
use crate::app::plugins::code::views::{Button, Toolbar};
use icons::Icon;
use std::sync::OnceLock;
use winc_i18n::Locale;

fn tip(bar: &Toolbar, b: Button) -> Arc<str> {
    static LABELS: [OnceLock<[Arc<str>; 18]>; Locale::COUNT] =
        [const { OnceLock::new() }; Locale::COUNT];
    let labels = LABELS[winc_i18n::locale().index()].get_or_init(|| {
        [
            Arc::from(t!("plugin-ink-select")),
            Arc::from(t!("plugin-ink-pen")),
            Arc::from(t!("plugin-ink-highlighter")),
            Arc::from(t!("plugin-ink-line")),
            Arc::from(t!("plugin-ink-arrow")),
            Arc::from(t!("plugin-ink-rectangle")),
            Arc::from(t!("plugin-ink-ellipse")),
            Arc::from(t!("plugin-ink-text")),
            Arc::from(t!("plugin-ink-eraser")),
            Arc::from(t!("plugin-ink-colour")),
            Arc::from(t!("plugin-ink-smaller")),
            Arc::from(t!("plugin-ink-larger")),
            Arc::from(t!("plugin-ink-smaller-text")),
            Arc::from(t!("plugin-ink-larger-text")),
            Arc::from(t!("plugin-ink-undo")),
            Arc::from(t!("plugin-ink-redo")),
            Arc::from(t!("plugin-ink-save")),
            Arc::from(t!("plugin-ink-revert")),
        ]
    });
    let text = bar.tools[bar.active].kind == "text";
    let at = match b {
        Button::Tool(i) => {
            let tool = &bar.tools[i];
            if let Some(title) = &tool.title {
                return title.clone();
            }
            match tool.kind {
                "select" => 0,
                "pen" => 1,
                "highlighter" => 2,
                "line" => 3,
                "arrow" => 4,
                "rectangle" => 5,
                "ellipse" => 6,
                "text" => 7,
                _ => 8,
            }
        }
        Button::Colour => 9,
        Button::Smaller => {
            if text {
                12
            } else {
                10
            }
        }
        Button::Larger => {
            if text {
                13
            } else {
                11
            }
        }
        Button::Undo => 14,
        Button::Redo => 15,
        Button::Save => 16,
        Button::Revert => 17,
    };
    labels[at].clone()
}

fn symbol(
    app: &App,
    frame: &mut Frame<'_>,
    (bar, b): (&Toolbar, Button),
    rect: Rect,
    c: Color,
    clip: Rect,
) {
    let (x, y) = center(rect);
    let icon = match b {
        Button::Tool(i) => {
            let tool = &bar.tools[i];
            if tool.icon.as_ref().is_some_and(|icon| {
                super::super::draw_coloured_icon(app, frame, icon, c, clip, |_| (x, y))
            }) {
                return;
            }
            match tool.kind {
                "pen" => Icon::Edit,
                "highlighter" => Icon::Highlight,
                "line" => {
                    return frame.stroke(
                        &[Stroke::Line(x - 6., y + 6., x + 6., y - 6.)],
                        1.5,
                        c,
                        clip,
                    );
                }
                "arrow" => Icon::ArrowUpRight,
                "ellipse" => Icon::Circle,
                "rectangle" => return icons::maximize(frame, (x, y), 12., false, c, clip),
                "text" => Icon::Type,
                "eraser" => Icon::Eraser,
                _ => {
                    return frame.polygon(
                        &[
                            (x - 5., y - 7.),
                            (x + 7., y + 1.),
                            (x + 2., y + 2.),
                            (x + 5., y + 7.),
                            (x + 2., y + 8.),
                            (x - 1., y + 3.),
                            (x - 5., y + 6.),
                        ],
                        c,
                        clip,
                    );
                }
            }
        }
        Button::Colour => {
            frame.rect_clipped(Rect::new(x - 8., y - 8., 16., 16.), 8., c, clip);
            frame.rect_clipped(
                Rect::new(x - 6., y - 6., 12., 12.),
                6.,
                Color::hex(bar.tools[bar.active].rgb),
                clip,
            );
            return;
        }
        Button::Smaller => Icon::Minus,
        Button::Larger => Icon::Plus,
        Button::Undo => Icon::Undo,
        Button::Redo => Icon::Redo,
        Button::Save => Icon::Save,
        Button::Revert => Icon::RotateCcw,
    };
    icons::stroke(frame, icon, (x, y), c, clip)
}

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    (doc, id): (DocumentId, &Arc<str>),
    (view, bar): (u64, Toolbar),
    area: Rect,
    clip: Rect,
) -> Rect {
    let n = bar.buttons().count();
    let cols = ((area.w / 28.) as usize).clamp(1, n);
    let rows = n
        .div_ceil(cols)
        .min(((area.h - 40.) / 27.).max(1.) as usize);
    let cols = n.div_ceil(rows);
    let width = (area.w / cols as f32).min(32.);
    let height = 28f32.min(width.max(20.));
    let h = height * rows as f32 + 6.;
    let left = area.x + (area.w - width * cols as f32) * 0.5;
    let p = app.palette.clone();
    frame.rect_clipped(Rect::new(area.x, area.y, area.w, h), 0., p.editor_bg, clip);
    frame.rect_clipped(
        Rect::new(area.x, area.y + h - 1., area.w, 1.),
        0.,
        p.separator,
        clip,
    );
    let stamp = app.page_hit_stamp(doc);
    for (i, b) in bar.buttons().enumerate() {
        let rect = Rect::new(
            left + (i % cols) as f32 * width,
            area.y + 2. + (i / cols) as f32 * height,
            width,
            height,
        );
        let hit = rect.intersect(clip);
        if hit.w <= 0. || hit.h <= 0. {
            continue;
        }
        let enabled = bar.enabled(b);
        let hover = enabled && app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len());
        let on = b == Button::Tool(bar.active) || b == Button::Revert && bar.confirm.is_some();
        draw_toggle(frame, &p, rect.inset(1., 1.), clip, hover, on);
        let colour = if !enabled {
            p.text_muted.alpha(0.4)
        } else if on {
            p.accent
        } else {
            p.text_muted
        };
        symbol(app, frame, (&bar, b), rect, colour, hit);
        if bar.focus == Some(i) {
            crate::view::dialog::focus_outline(
                frame,
                rect.inset(1., 1.),
                RADIUS_ROW,
                p.accent,
                clip,
            )
        }
        app.hits.plugin_page.push((
            hit,
            PageHit {
                stamp,
                doc,
                id: id.clone(),
                url: None,
                kind: if enabled {
                    HitKind::Ink(view, b)
                } else {
                    HitKind::Inert
                },
                tip: Some(tip(&bar, b)),
            },
        ))
    }
    Rect::new(area.x, area.y + h, area.w, (area.h - h).max(0.))
}
