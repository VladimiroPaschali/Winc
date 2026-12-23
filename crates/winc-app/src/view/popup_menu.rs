//! 窗口内绘制的菜单（没有系统菜单时，见 `app/input/context_menu/popup.rs`）：一张和其他浮层
//! 同样的卡片，含有选项或开关的菜单在各行左边留出打勾的一列，右边是快捷键或子菜单的箭头。
//! 各级菜单的位置在这里算好，记回菜单里，悬停和点击按它判断。

use super::popover::{edge_above, edge_below, rule_y, text_box};
use super::*;
use crate::app::{
    CHECK_COLUMN, FontSample, FontSamples, GRID_COLS, ICON_COLUMN, MenuIcon, POPUP_PAD, PopupCell,
    PopupLevel, PopupMenu, PopupRow,
};
use crate::icons::Direction;
use cpui_render::{FillRule, Path};
use zeno::Command;

/// 一行的高度（逻辑像素）。
pub(super) const ROW: f32 = 24.0;
/// 标题下面还有一行小字时，一行的高度（逻辑像素）。
const ROW_TALL: f32 = 40.0;
/// 分隔线那一行的高度（逻辑像素）。
pub(super) const SEPARATOR: f32 = 9.0;
/// 图标网格单个按钮的宽高（逻辑像素）：正方形，与 [`GRID_GAP`] 一起使行距、列距相等。
pub(super) const GRID_CELL: (f32, f32) = (30.0, 30.0);
/// 图标网格按钮之间的行/列间距（逻辑像素）。
pub(super) const GRID_GAP: f32 = 4.0;
/// 图标网格左右两侧的内边距（逻辑像素）。
pub(super) const GRID_PAD_X: f32 = 12.0;
/// 图标网格上下两侧的内边距（逻辑像素）。
pub(super) const GRID_PAD_Y: f32 = 4.0;
/// 文字右边到快捷键、箭头的最小间距（逻辑像素）。
const KEY_GAP: f32 = 28.0;
/// 右边留白（逻辑像素）。
pub(super) const RIGHT_PAD: f32 = 12.0;
/// 不留打勾一列的菜单中，文字（有图标时为图标列）离左边的距离（逻辑像素，12）：与右边留白
/// [`RIGHT_PAD`] 相同，文字左右对称。
const TEXT_INSET: f32 = RIGHT_PAD;
/// 菜单的最小、最大宽度（逻辑像素）。
const WIDTH: (f32, f32) = (160.0, 420.0);
/// 菜单离窗口边缘至少留出的距离（逻辑像素）。
pub(super) const MARGIN: f32 = 8.0;
/// 行底色左右缩进的距离（逻辑像素）。
pub(super) const ROW_INSET: f32 = 4.0;
/// 分隔线左右缩进的距离（逻辑像素，10）：比行底色再缩进 6，分隔线比悬停的底色短。
pub(super) const SEPARATOR_INSET: f32 = ROW_INSET + 6.0;
/// 选中底色上的文字颜色和次要文字颜色。
pub(super) fn band_ink(p: &Palette) -> (Color, Color) {
    let ink = p.text_on_accent;
    (ink, ink.alpha(ink.a * 0.8))
}

/// 绘制窗口内的菜单（打开着时），并把各级菜单的位置记回菜单。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    app.track_card(Card::Menu, app.popup().is_some());
    let Some(mut popup) = app
        .overlays
        .context_menu
        .as_mut()
        .and_then(|menu| menu.popup.take())
    else {
        return;
    };
    let window = app.layout.window;
    let mut grid_tip: Option<(Rect, String)> = None;
    for l in 0..popup.levels.len() {
        let lead = lead(&popup, l);
        let (w, content) = measure(app, frame, &popup.levels[l].rows, lead);
        let w = if l == 0 { w.max(popup.min_width) } else { w };
        // 宽高不超过窗口减去两侧的边距；窗口比两侧边距还小时为 0。
        let w = w.min(window.w - 2.0 * MARGIN).max(0.0);
        let mut h = content.min(window.h - 2.0 * MARGIN).max(0.0);
        let (x, y) = if l == 0 {
            let mut y = popup.at.1;
            // 指定了下沿且上方放得下：菜单的下沿落在这条线上。
            let lifted = popup
                .above
                .filter(|edge| content <= edge - window.y - MARGIN);
            if let Some(edge) = lifted {
                y = edge - h;
            } else if let Some((top, bottom)) = popup.line {
                // 附在一行上：放在这一行下方，放不下时放在上方；两边都放不下时放在空间较大的一边，
                // 高度限在这一边内，其余的滚动。从状态栏弹出的菜单因此不遮挡状态栏。
                let below = (window.bottom() - MARGIN - edge_below(bottom)).max(0.0);
                let above = (edge_above(top) - window.y - MARGIN).max(0.0);
                if content <= below || content > above && below >= above {
                    h = h.min(below);
                    y = edge_below(bottom);
                } else {
                    h = h.min(above);
                    y = edge_above(top) - h;
                }
            } else if y + h > window.bottom() - MARGIN && y - h >= window.y + MARGIN {
                y -= h;
            }
            let x = match popup.text_x {
                Some(text_x) => text_x - lead.0 - lead.1,
                None if popup.right_aligned => popup.at.0 - w,
                None => popup.at.0,
            };
            (x, y)
        } else {
            // 子菜单贴着展开它的那一行，在上一级的右边；放不下时放到左边。
            let parent = &popup.levels[l - 1];
            let row = popup.levels[l]
                .parent
                .and_then(|r| parent.row_rects.get(r))
                .copied()
                .unwrap_or(parent.rect);
            let right = parent.rect.right() - 2.0;
            let x = if right + w <= window.right() - MARGIN {
                right
            } else {
                parent.rect.x - w + 2.0
            };
            (x, row.y - POPUP_PAD)
        };
        // 上界不低于下界：窗口放不下时菜单贴着左上的边距。
        let (left, top) = (window.x + MARGIN, window.y + MARGIN);
        let x = x.clamp(left, (window.right() - MARGIN - w).max(left));
        let y = y.clamp(top, (window.bottom() - MARGIN - h).max(top));
        let level = &mut popup.levels[l];
        level.rect = Rect::new(x, y, w, h);
        level.content = content;
        level.scroll = level.scroll.clamp(0.0, (content - h).max(0.0));
        let mut top = y + POPUP_PAD - drawn_scroll(level.scroll);
        level.row_rects = level
            .rows
            .iter()
            .map(|row| {
                let rect = Rect::new(x, top, w, row_height(row));
                top += rect.h;
                rect
            })
            .collect();
        level.cell_rects.clear();
    }
    // 出现的动画只用于刚弹出的一级菜单，它从弹出的位置展开。
    let opening = match &popup.levels[..] {
        [level] => {
            let (rect, (x, y)) = (level.rect, popup.at);
            let origin = (
                x.clamp(rect.x, rect.right()),
                y.clamp(rect.y, rect.bottom()),
            );
            Some((rect, origin))
        }
        _ => None,
    };
    let mut paint = |app: &mut App, frame: &mut Frame<'_>| {
        for l in 0..popup.levels.len() {
            let lead = lead(&popup, l);
            if let Some(tip) = draw_level(app, frame, &mut popup.levels[l], lead, &popup.fonts) {
                grid_tip = Some(tip);
            }
        }
    };
    match opening {
        Some(place) => draw_pop_in(app, frame, Card::Menu, place, paint),
        None => paint(app, frame),
    }
    if let Some((anchor, label)) = grid_tip {
        tooltip::draw_instant_tip(app, frame, anchor, &label);
    }
    app.load_font_samples(&popup.fonts);
    if let Some(menu) = app.overlays.context_menu.as_mut() {
        menu.popup = Some(popup);
    }
}

/// 第 `l` 级菜单文字左侧两列的宽度（逻辑像素）：打勾的一列（不留时为 [`TEXT_INSET`]）和整级
/// 共享的图标对齐列（仅全部菜单项均带图标时为 [`ICON_COLUMN`]，否则为 0）。
///
/// 按筛选前的全部行决定：键入文字筛选时各行不左右移动。
fn lead(popup: &PopupMenu, l: usize) -> (f32, f32) {
    let rows = popup.unfiltered(l);
    (check_column(rows), icon_column(rows))
}

/// 打勾那一列的宽度：有一行可以打勾时为 [`CHECK_COLUMN`]，否则为 [`TEXT_INSET`]，见
/// [`can_check`]。
///
/// 只看是否可以打勾，不看当前是否打勾：同一个菜单每次打开时文字的位置相同。
pub(super) fn check_column(rows: &[PopupRow]) -> f32 {
    if rows.iter().any(can_check) {
        CHECK_COLUMN
    } else {
        TEXT_INSET
    }
}

/// 一行是否可以打勾：本级中的选项或开关、目录菜单的一项，以及本级自己带勾选的子菜单行。
///
/// 子菜单内部的可勾选行只在该子菜单（下一级）留出打勾列，不拖累父级菜单。
fn can_check(row: &PopupRow) -> bool {
    match row {
        PopupRow::Item {
            checked, checkable, ..
        } => *checked || *checkable,
        PopupRow::Submenu { checked, .. } => *checked,
        PopupRow::Entry { .. } => true,
        PopupRow::Separator | PopupRow::Query(_) | PopupRow::Grid(_) => false,
    }
}

/// 图标网格需要的宽度（固定容纳 `GRID_COLS` 列）。
pub(super) fn grid_width() -> f32 {
    2.0 * GRID_PAD_X
        + GRID_COLS as f32 * GRID_CELL.0
        + (GRID_COLS.saturating_sub(1)) as f32 * GRID_GAP
}

/// 容纳 `count` 个按钮的图标网格需要的高度。
pub(super) fn grid_height_for(count: usize) -> f32 {
    let rows = count.div_ceil(GRID_COLS).max(1) as f32;
    2.0 * GRID_PAD_Y + rows * GRID_CELL.1 + (rows - 1.0) * GRID_GAP
}

/// 图标网格需要的高度。
fn grid_height(cells: &[PopupCell]) -> f32 {
    grid_height_for(cells.len())
}

/// 一级菜单需要的宽度和内容高度（逻辑像素）；`(check, icons)` 分别为打勾列宽和整级对齐图标列宽。
///
/// 宽度向上取整到整数：绘制时按菜单的位置减出文字可用的宽度，舍入误差不会使最宽的一行被截短。
fn measure(
    app: &App,
    frame: &mut Frame<'_>,
    rows: &[PopupRow],
    (check, icons): (f32, f32),
) -> (f32, f32) {
    let size = app.fonts.ui;
    let small = app.fonts.ui_small;
    let mut w: f32 = 0.0;
    let mut h = 2.0 * POPUP_PAD;
    for row in rows {
        h += row_height(row);
        let (row_lead, text) = match row {
            PopupRow::Separator => continue,
            PopupRow::Grid(_) => {
                w = w.max(grid_width());
                continue;
            }
            PopupRow::Item { label, key, .. } => {
                let title = frame.measure(Font::ui(size), &label.title);
                let subtitle = label
                    .subtitle
                    .as_deref()
                    .map_or(0.0, |s| frame.measure(Font::ui(small), s));
                let key = if key.is_empty() {
                    0.0
                } else {
                    KEY_GAP + frame.measure(Font::ui(small), key)
                };
                (check + row_icon_width(row), title.max(subtitle) + key)
            }
            PopupRow::Submenu { label, .. } => (
                check + row_icon_width(row),
                frame.measure(Font::ui(size), &label.title) + KEY_GAP,
            ),
            PopupRow::Entry { name, dir, .. } => {
                let arrow = if *dir { KEY_GAP } else { 0.0 };
                (
                    check + row_icon_width(row),
                    frame.measure(Font::ui(size), name) + arrow,
                )
            }
            PopupRow::Query(query) => (check + icons, frame.measure(Font::ui(size), query)),
        };
        w = w.max(row_lead + text + RIGHT_PAD);
    }
    (w.ceil().clamp(WIDTH.0, WIDTH.1), h)
}

/// 单行图标占用的宽度：该行自身带图标时为 [`ICON_COLUMN`]，否则为 0。
///
/// 无图标的行不预留图标列，文字直接从打勾列右侧开始，与图标左缘对齐（与 macOS `NSMenu` 一致）。
fn row_icon_width(row: &PopupRow) -> f32 {
    match row {
        PopupRow::Item { icon: Some(_), .. }
        | PopupRow::Submenu { icon: Some(_), .. }
        | PopupRow::Entry { .. } => ICON_COLUMN,
        _ => 0.0,
    }
}

/// 整级菜单共享的图标对齐列宽：用于 `PopupRow::Query` 和 [`PopupMenu::text_x`] 对齐。
///
/// 全部菜单项都带图标时返回 [`ICON_COLUMN`]（如目录菜单），混合或无图标菜单返回 0。
fn icon_column(rows: &[PopupRow]) -> f32 {
    let mut has_item = false;
    for row in rows {
        match row {
            PopupRow::Item { icon, .. } | PopupRow::Submenu { icon, .. } => {
                has_item = true;
                if icon.is_none() {
                    return 0.0;
                }
            }
            PopupRow::Entry { .. } => has_item = true,
            PopupRow::Separator | PopupRow::Query(_) | PopupRow::Grid(_) => {}
        }
    }
    if has_item { ICON_COLUMN } else { 0.0 }
}

/// 一行的高度。
fn row_height(row: &PopupRow) -> f32 {
    match row {
        PopupRow::Separator => SEPARATOR,
        PopupRow::Grid(cells) => grid_height(cells),
        PopupRow::Item { label, .. } if label.subtitle.is_some() => ROW_TALL,
        _ => ROW,
    }
}

/// 返回第 `i` 行（在 `rect`）的首行或末行文字所在的行和字体：`last` 为真时取末行（带小字的
/// 一行为小字），否则取标题。
fn text_line(app: &App, row: Option<(&PopupRow, &Rect)>, last: bool) -> Option<(Rect, Font)> {
    let (row, rect) = row?;
    match row {
        PopupRow::Separator | PopupRow::Grid(_) => None,
        PopupRow::Item { label, .. } if last && label.subtitle.is_some() => {
            let line = Rect::new(rect.x, rect.y + ROW - 6.0, rect.w, ROW - 4.0);
            Some((line, Font::ui(app.fonts.ui_small)))
        }
        _ => Some((
            Rect::new(rect.x, rect.y, rect.w, ROW),
            Font::ui(app.fonts.ui),
        )),
    }
}

/// 返回第 `i` 行分隔线（在 `rect`）的上沿：位于上一行末行文字与下一行标题的字形框之间的正中；
/// 前后不是文字时位于该行的正中。
fn separator_y(app: &App, frame: &Frame<'_>, level: &PopupLevel, i: usize, rect: Rect) -> f32 {
    let at = |i: usize| level.rows.get(i).zip(level.row_rects.get(i));
    let before = i.checked_sub(1).and_then(|i| text_line(app, at(i), true));
    let after = text_line(app, at(i + 1), false);
    let above = before.map_or(rect.y, |(line, font)| text_box(app, frame, line, font).1);
    let below = after.map_or(rect.bottom(), |(line, font)| {
        text_box(app, frame, line, font).0
    });
    rule_y(above, below, frame.scale())
}

/// 绘制一级菜单：卡片、图标网格、各行的悬停底色、勾、文字、快捷键和子菜单箭头。`(check, icons)`
/// 分别为打勾列宽和整级对齐图标列宽（普通行仅在自身有图标时缩进 [`ICON_COLUMN`]）。悬停在图标
/// 网格按钮上时返回其提示锚点与标题。
fn draw_level(
    app: &App,
    frame: &mut Frame<'_>,
    level: &mut PopupLevel,
    (check, icons): (f32, f32),
    fonts: &FontSamples,
) -> Option<(Rect, String)> {
    let p = &*app.palette;
    let card = level.rect;
    draw_card(frame, p, card, RADIUS_POPUP, p.popup_bg);
    let clip = card.inset(0.0, POPUP_PAD);
    let mut grid_tip: Option<(Rect, String)> = None;
    let mut cell_rects = Vec::new();
    for (i, (row, rect)) in level.rows.iter().zip(&level.row_rects).enumerate() {
        if rect.bottom() < clip.y || rect.y > clip.bottom() {
            continue;
        }
        let (title, subtitle, icon, checked, enabled, danger, key, submenu) = match row {
            PopupRow::Separator => {
                let y = separator_y(app, frame, level, i, *rect);
                let width = rect.w - 2.0 * SEPARATOR_INSET;
                let line = Rect::new(rect.x + SEPARATOR_INSET, y, width, 1.0);
                frame.rect_clipped(line, 0.0, p.separator, clip);
                continue;
            }
            PopupRow::Grid(cells) => {
                let inner_w = GRID_COLS as f32 * GRID_CELL.0
                    + (GRID_COLS.saturating_sub(1)) as f32 * GRID_GAP;
                let start_x = rect.x + ((rect.w - inner_w) / 2.0).max(GRID_PAD_X);
                let start_y = rect.y + GRID_PAD_Y;
                for (ci, cell) in cells.iter().enumerate() {
                    let col = ci % GRID_COLS;
                    let r = ci / GRID_COLS;
                    let cx = start_x + col as f32 * (GRID_CELL.0 + GRID_GAP);
                    let cy = start_y + r as f32 * (GRID_CELL.1 + GRID_GAP);
                    let cell_rect = Rect::new(cx.round(), cy.round(), GRID_CELL.0, GRID_CELL.1);
                    cell_rects.push((i, ci, cell_rect));
                    let cell_hovered = level.hover == Some(i) && level.hover_cell == Some(ci);
                    let tint = if cell_hovered {
                        frame.rect_clipped(cell_rect, RADIUS_ROW, p.accent_fill, clip);
                        p.text_on_accent
                    } else if cell.checked {
                        let fill = p.accent.alpha(p.accent.a * 0.16);
                        frame.rect_clipped(cell_rect, RADIUS_ROW, fill, clip);
                        p.accent
                    } else {
                        p.text_muted
                    };
                    if let Some(icon) = cell.icon {
                        let (iw, ih) = icon.size();
                        let at = (
                            cell_rect.x + (cell_rect.w - iw) / 2.0,
                            cell_rect.y + (cell_rect.h - ih) / 2.0,
                        );
                        app.draw_menu_icon_tinted(frame, icon, at, Some(tint), clip);
                    }
                    if cell_hovered {
                        grid_tip = Some((cell_rect, cell.label.title.clone()));
                    }
                }
                continue;
            }
            PopupRow::Item {
                label,
                icon,
                key,
                enabled,
                checked,
                danger,
                ..
            } => (
                label.title.as_str(),
                label.subtitle.as_deref(),
                *icon,
                *checked,
                *enabled,
                *danger,
                key.as_str(),
                false,
            ),
            PopupRow::Submenu {
                label,
                icon,
                checked,
                ..
            } => (
                label.title.as_str(),
                None,
                *icon,
                *checked,
                true,
                false,
                "",
                true,
            ),
            PopupRow::Entry {
                name, dir, checked, ..
            } => {
                let icon = if *dir {
                    MenuIcon::Folder
                } else {
                    let (glyph, colors) = winc_theme::file_kind(name);
                    MenuIcon::File(glyph, colors)
                };
                (
                    name.as_str(),
                    None,
                    Some(icon),
                    *checked,
                    true,
                    false,
                    "",
                    *dir,
                )
            }
            // 键入的文字：搜索图标放在打勾的一列，不留这一列时放在右端；文字与各行的名称对齐，
            // 下面一条分隔线。
            PopupRow::Query(query) => {
                let title_row = Rect::new(rect.x, rect.y, rect.w, ROW);
                let cy = icon_center_y(app, title_row, app.fonts.ui);
                let icon_x = match check == CHECK_COLUMN {
                    true => rect.x + 13.0,
                    false => rect.right() - RIGHT_PAD - 4.0,
                };
                icons::search(frame, (icon_x, cy), 0.75, p.text_muted, clip);
                let text_x = rect.x + check + icons;
                ui_text(frame, app, text_x, title_row, query, p.text, clip);
                let width = rect.w - 2.0 * SEPARATOR_INSET;
                let line = Rect::new(rect.x + SEPARATOR_INSET, rect.bottom() - 1.0, width, 1.0);
                frame.rect_clipped(line, 0.0, p.separator, clip);
                continue;
            }
        };
        let hovered = level.hover == Some(i);
        if hovered {
            let band = rect.inset(ROW_INSET, 1.0);
            let fill = if danger { p.error } else { p.accent_fill };
            frame.rect_clipped(band, RADIUS_ROW, fill, clip);
        }
        let (ink, dim, icon_tint) = if hovered {
            let (ink, dim) = band_ink(p);
            (ink, dim, Some(ink))
        } else if danger && enabled {
            (p.error, p.error, Some(p.error))
        } else if enabled {
            (p.text, p.text_dim, None)
        } else {
            (p.text_dim, p.text_dim, Some(p.text_dim))
        };
        let title_row = Rect::new(rect.x, rect.y, rect.w, ROW);
        if checked {
            let cy = icon_center_y(app, title_row, app.fonts.ui);
            icons::check(frame, (rect.x + 13.0, cy), 9.0, ink, clip);
        }
        if let Some(icon) = icon {
            let (w, h) = icon.size();
            let cy = icon_center_y(app, title_row, app.fonts.ui);
            let at = (rect.x + check + (ICON_COLUMN - 6.0 - w) / 2.0, cy - h / 2.0);
            app.draw_menu_icon_tinted(frame, icon, at, icon_tint, clip);
        }
        let text_x = rect.x + check + if icon.is_some() { ICON_COLUMN } else { 0.0 };
        let right = rect.right() - RIGHT_PAD;
        let mut room = right - text_x;
        if !key.is_empty() {
            let w = frame.measure(Font::ui(app.fonts.ui_small), key);
            ui_text_small(frame, app, right - w, title_row, key, dim, clip);
            room -= w + KEY_GAP / 2.0;
        }
        if submenu {
            let cy = icon_center_y(app, title_row, app.fonts.ui);
            icons::chevron(frame, (right - 3.0, cy), 6.0, Direction::Right, dim, clip);
            room -= KEY_GAP / 2.0;
        }
        let sample = match row {
            PopupRow::Item { font: true, .. } if hovered => fonts.get(title),
            _ => None,
        };
        if let Some(sample) = sample {
            let at = (text_x, ui_baseline(app, title_row, app.fonts.ui));
            let path = sample_path(&sample, at, app.fonts.ui, room.max(0.0));
            let row = title_row.intersect(clip);
            frame.fill_path(&path, FillRule::NonZero, ink, row);
        } else {
            let title = ellipsize(frame, title, app.fonts.ui, room.max(0.0));
            ui_text(frame, app, text_x, title_row, &title, ink, clip);
        }
        if let Some(subtitle) = subtitle {
            let line = Rect::new(rect.x, rect.y + ROW - 6.0, rect.w, ROW - 4.0);
            let subtitle = ellipsize(frame, subtitle, app.fonts.ui_small, room.max(0.0));
            ui_text_small(frame, app, text_x, line, &subtitle, dim, clip);
        }
    }
    level.cell_rects = cell_rects;
    grid_tip
}

/// 字体名 `sample` 以字号 `size` 显示、基线左端在 `(x, y)` 处的轮廓。宽度超过 `room` 时缩小字号，
/// 名称始终完整显示。
fn sample_path(sample: &FontSample, (x, y): (f32, f32), size: f32, room: f32) -> Path {
    let size = size.min(room / sample.width.max(f32::EPSILON));
    let at = |p: zeno::Point| (x + p.x * size, y + p.y * size);
    let mut path = Path::new();
    for command in &sample.outline {
        match *command {
            Command::MoveTo(p) => {
                let (x, y) = at(p);
                path.move_to(x, y);
            }
            Command::LineTo(p) => {
                let (x, y) = at(p);
                path.line_to(x, y);
            }
            Command::QuadTo(a, p) => {
                let ((cx, cy), (x, y)) = (at(a), at(p));
                path.quad_to(cx, cy, x, y);
            }
            Command::CurveTo(a, b, p) => {
                let (a, b, p) = (at(a), at(b), at(p));
                path.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
            }
            Command::Close => {
                path.close();
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::MenuLabel;

    fn item(icon: Option<MenuIcon>) -> PopupRow {
        PopupRow::Item {
            label: MenuLabel {
                title: "Item".to_owned(),
                subtitle: None,
                tooltip: None,
            },
            icon,
            key: String::new(),
            enabled: true,
            checked: false,
            checkable: false,
            danger: false,
            tag: 1,
            font: false,
        }
    }

    #[test]
    fn iconless_rows_do_not_reserve_icon_column_in_mixed_menus() {
        let with_icon = item(Some(MenuIcon::Folder));
        let without_icon = item(None);
        assert_eq!(row_icon_width(&with_icon), ICON_COLUMN);
        assert_eq!(row_icon_width(&without_icon), 0.0);

        let mixed = [with_icon, PopupRow::Separator, without_icon];
        assert_eq!(icon_column(&mixed), 0.0);

        let all_icons = [item(Some(MenuIcon::Folder)), item(Some(MenuIcon::Folders))];
        assert_eq!(icon_column(&all_icons), ICON_COLUMN);
    }
}
