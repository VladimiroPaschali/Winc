//! 图片、热点与动画播放条。

use super::*;
use crate::app::plugins::page_input::AnimButton;
use crate::app::plugins::pages::{Anim, AnimState, MAX_BOX, Media};

/// 登记可见或即将显示的尺寸。按物理像素绘制，限制高倍率屏幕上的缓冲区大小。
pub(super) fn pixels(
    app: &mut App,
    frame: &mut Frame<'_>,
    source: (DocumentId, &MediaSource),
    rect: Rect,
    clip: Rect,
    draw: bool,
) -> Option<bool> {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return Some(false);
    }
    let scale = frame.scale().min(f32::from(MAX_BOX) / rect.w.max(rect.h));
    let side = |n: f32| (n * scale).round().max(1.0) as u32;
    let size = (side(rect.w), side(rect.h));
    let path = app.request_page_pixels(source.0, source.1, size)?;
    if !draw {
        return Some(false);
    }
    let pixels = match app.page_image_slots()?.get(&path)? {
        ImageSlot::Ready { pixels, .. } => pixels,
        ImageSlot::Failed => return None,
        ImageSlot::Loading => return Some(false),
    };
    let exact = pixels.iter().find(|px| (px.width, px.height) == size);
    let Some(px) = exact.or_else(|| pixels.first()) else {
        return Some(false);
    };
    if exact.is_some() && scale == frame.scale() {
        frame.pixels((rect.x, rect.y), px.width, px.height, &px.rgba, clip);
    } else {
        frame.pixels_scaled(rect, px.width, px.height, &px.rgba, clip);
    }
    Some(true)
}

/// 图片和命中区域使用相同的裁剪范围。等待像素时返回假，不接受热点点击。
pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    media: &Media,
    rect: Rect,
    scale: f32,
) -> bool {
    let clip = rect.intersect(paint.area);
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return true;
    }
    let ready = pixels(app, frame, (paint.doc, &media.source), rect, clip, true);
    if ready != Some(true) {
        let alt = clipped(&mut paint.labels, frame, &media.alt, app.fonts.ui, rect.w);
        ui_text(frame, app, rect.x, rect, alt, app.palette.text_muted, clip);
        return ready.is_none();
    }
    if !media.hotspots.is_empty() {
        let index = app.hits.page_images.len();
        app.hits
            .page_images
            .push(crate::app::plugins::page_input::ImageHit {
                rect,
                scale,
                spots: media.hotspots.clone(),
            });
        app.hits.plugin_page.push((
            clip,
            PageHit {
                stamp: paint.stamp,
                doc: paint.doc,
                id: empty_id(),
                url: None,
                kind: HitKind::Image(index),
                tip: None,
            },
        ));
    }
    true
}

/// 只请求当前帧和按播放方向紧接着的两帧。
pub(super) fn animation(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    (key, anim): (&Arc<str>, &Anim),
    rect: Rect,
    (width, scale): (f32, f32),
) {
    let state = app
        .plugin_page(paint.doc)
        .and_then(|page| page.view.anims.get(key))
        .cloned()
        .unwrap_or_else(|| AnimState::initial(anim));
    let image = Rect::new(rect.x, rect.y, width, rect.h - BUTTON_H - 4.0);
    let ready = draw(app, frame, paint, &anim.frames[state.frame], image, scale);
    app.schedule_animation(paint.doc, key, anim, ready);
    let mut ahead = state.clone();
    for _ in 0..2 {
        let before = ahead.frame;
        ahead.advance(anim);
        if ahead.frame == before || ahead.frame == state.frame {
            break;
        }
        pixels(
            app,
            frame,
            (paint.doc, &anim.frames[ahead.frame].source),
            image,
            paint.area,
            false,
        );
    }
    let bar = Rect::new(rect.x, rect.bottom() - BUTTON_H, rect.w, BUTTON_H);
    if bar.y < paint.area.bottom() && bar.bottom() > paint.area.y {
        strip(app, frame, paint, (key, anim), &state, bar);
    }
}

fn strip(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &mut RowPaint,
    (key, anim): (&Arc<str>, &Anim),
    state: &AnimState,
    bar: Rect,
) {
    let p = &app.palette;
    let clip = paint.area.intersect(bar);
    let enabled = anim.frames.len() > 1;
    let hit = |button, tip: &Arc<str>| PageHit {
        stamp: paint.stamp,
        doc: paint.doc,
        id: key.clone(),
        url: None,
        kind: if enabled {
            HitKind::Anim(button)
        } else {
            HitKind::Inert
        },
        tip: Some(Arc::clone(tip)),
    };
    if paint.focused(key) {
        super::super::dialog::focus_outline(
            frame,
            bar.inset(-2.0, -2.0),
            RADIUS_ROW,
            p.accent,
            paint.ring,
        );
    }
    use std::sync::OnceLock;
    use winc_i18n::Locale;
    static TIPS: [OnceLock<[Arc<str>; 4]>; Locale::COUNT] =
        [const { OnceLock::new() }; Locale::COUNT];
    let [previous, play, pause, next] = TIPS[winc_i18n::locale().index()].get_or_init(|| {
        [
            Arc::from(t!("editor-page-previous-frame")),
            Arc::from(t!("editor-page-play")),
            Arc::from(t!("editor-page-pause")),
            Arc::from(t!("editor-page-next-frame")),
        ]
    });
    let toggle = if state.playing { pause } else { play };
    let width = BUTTON_H.min(bar.w / 5.0);
    let mut x = bar.x;
    for (button, tip) in [
        (AnimButton::Previous, previous),
        (AnimButton::Toggle, toggle),
        (AnimButton::Next, next),
    ] {
        let rect = Rect::new(x, bar.y, width, bar.h);
        if enabled && app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len()) {
            frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
        }
        let color = if enabled { p.text } else { p.text_dim };
        let (cx, cy) = (x + width * 0.5, bar.y + bar.h * 0.5);
        let line = |x| Rect::new(x, cy - 5.0, 2.0, 10.0);
        if button == AnimButton::Toggle && state.playing {
            for dx in [-4.0, 2.0] {
                frame.rect_clipped(line(cx + dx), 0.0, color, clip);
            }
        } else {
            let d = if button == AnimButton::Previous {
                -1.0
            } else {
                1.0
            };
            let left = cx - d * 4.0;
            frame.polygon(
                &[(left, cy - 5.0), (left, cy + 5.0), (cx + d * 4.0, cy)],
                color,
                clip,
            );
            if button != AnimButton::Toggle {
                frame.rect_clipped(line(cx + d * 5.0 - 1.0), 0.0, color, clip);
            }
        }
        app.hits
            .plugin_page
            .push((rect.intersect(clip), hit(button, tip)));
        x += width;
    }
    let count = anim.frames.len();
    let label = &anim.labels[state.frame];
    let room = (bar.right() - x) * 0.4;
    let text = clipped(&mut paint.labels, frame, label, app.fonts.ui, room);
    ui_text(
        frame,
        app,
        bar.right() - room,
        bar,
        text,
        p.text_muted,
        clip,
    );
    let track = Rect::new(
        x + 6.0,
        bar.y,
        (bar.right() - room - x - 16.0).max(1.0),
        bar.h,
    );
    let t = state.frame as f32 / (count - 1).max(1) as f32;
    let y = bar.y + bar.h / 2.0;
    let fill = t * track.w;
    frame.rect_clipped(
        Rect::new(track.x, y - 2.0, track.w, 4.0),
        2.0,
        p.switch_off,
        clip,
    );
    frame.rect_clipped(Rect::new(track.x, y - 2.0, fill, 4.0), 2.0, p.accent, clip);
    frame.rect_clipped(
        Rect::new(track.x + fill - 5.0, y - 5.0, 10.0, 10.0),
        5.0,
        p.accent,
        clip,
    );
    app.hits
        .plugin_page
        .push((track.intersect(clip), hit(AnimButton::Scrub, label)));
}
