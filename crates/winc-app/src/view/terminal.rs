//! 终端面板的绘制：标签栏、网格（看回滚时显示的是回滚缓冲中的行）、选区和查找的匹配、光标、输入法组
//! 字、查找条；有 shell 集成时还有命令块：色带、时长和退出码、折起的输出、吸顶的命令行。
//!
//! 网格按终端字体等宽排版（每格宽 `app.metrics.terminal_cell`、每行高 `terminal_line_height`，字形
//! 缓存与编辑区共用）：一行先画所有样式段的底色，再画选区和查找的底色，最后画字和下划线，宽字符不会
//! 被后一段的底色遮住；对比度不够时按 `terminal.minimumContrast` 调整文字的颜色，以颜色拼接图形的字
//! 符（制表符、方块元素、Powerline 分隔符）除外。

mod debug;

pub(in crate::view) use debug::{STATUS_CHROME, STATUS_DOT, STATUS_GAP, STATUS_PAD};
mod grid;
mod list;
mod powerline;
mod problems;
mod tabs;

/// 返回底部状态栏使用的调试状态胶囊（不含异常原因后缀）。
pub(in crate::view) fn debug_status_badge(app: &App) -> Option<(String, Color, Color, Color)> {
    debug::status_badge(app, false)
}

use grid::*;

use cpui_render::{Color, Font, Frame, Rect};
use winc_i18n::t;
use winc_pty::protocol::{Attrs, Block, Color as TermColor, Line, Modes, Style, Underline};
use winc_pty::width::cells;

use super::*;
use crate::app::Focus;
use crate::app::MARK_W;
use crate::app::terminal::strip::{TAB_GAP, TAB_STANDARD};
use crate::app::terminal::{
    BAND_X, BlockHit, Dock, FIND_OPTIONS_MIN, FindPart, HeaderHit, TabEnd, TermTab, ViewRow,
    format_duration, header_height, tab_inset,
};
use winc_theme::{BUTTON, BUTTON_GAP, BUTTON_SMALL, RADIUS_TAB, TOGGLE_W, readable};

/// 标签栏上一个标签的高度（逻辑像素），与编辑区的标签相同。
const TAB_H: f32 = winc_theme::TAB_HEIGHT;
/// 标签左内边距（逻辑像素），与编辑区标签相同。
pub(super) const TAB_PAD_X: f32 = 10.0;
/// 状态点的直径（逻辑像素），与编辑区标签的未保存圆点相同。
const TAB_DOT: f32 = 6.0;
/// 终端标签文字离左沿的距离（逻辑像素）：左内边距、状态点、间隔 6。状态点的位置总是留着，
/// 状态变化时标签宽度不变。
pub(super) const TAB_TEXT_X: f32 = TAB_PAD_X + TAB_DOT + 6.0;
/// 名字宽 `text`、文字左起 `text_x`（逻辑像素）的标签需要的宽度：名字向上取整，使标签宽度
/// 和名字可用的宽度都是整数逻辑像素，小数缩放下名字也不会因为舍入少一点点而被省略。
pub(super) fn tab_width(text: f32, text_x: f32) -> f32 {
    text.ceil() + text_x + workspace::top_bar::TAB_TAIL
}
/// 最右端的按钮离面板右边的距离（逻辑像素），与编辑区标签栏相同。
const BUTTONS_END: f32 = 8.0;
/// 横向标签时标签栏至少留给标签的宽度（逻辑像素）：一个标准宽度的标签和「+」。面板更窄时
/// 依次省去拆分、移到编辑器标签和最大化按钮。
const TABS_KEPT: f32 = TAB_STANDARD + TAB_GAP + BUTTON;
/// 成功命令色带的不透明度（0–1）：大多数命令都成功，满色的长条会比失败的红色更显眼。
///
/// 取自调参：对照深色和浅色主题，长输出旁的色带可辨认且不抢正文。鼠标悬停时恢复满色。
const SUCCESS_BAND_ALPHA: f32 = 0.45;
/// 「重新启动」按钮上回车图标占的宽度，含与文字的间距（逻辑像素）。
const RESTART_ICON: f32 = icons::RETURN_KEY_WIDTH + 5.0;
/// 显示命令时长的下限（毫秒）：时长保留一位小数（秒），不足该值时会显示为 0.0 s。
const MIN_SHOWN_DURATION: u32 = 50;

/// 绘制终端面板。
///
/// 面板关着时什么也不绘制。
pub(super) fn draw_terminal(app: &mut App, frame: &mut Frame<'_>) {
    draw_panel(app, frame);
    draw_tab_drop(app, frame);
    draw_aux_drop(app, frame);
}

/// 拖出的辅助标签：标出松开后放进的辅助栏（收着时是编辑区靠那一侧的一条）或侧栏，一张写着
/// 标签名的卡片跟着鼠标，与拖动终端标签相同。
fn draw_aux_drop(app: &App, frame: &mut Frame<'_>) {
    let Some(tab) = app.dragged_aux_tab() else {
        return;
    };
    let p = &*app.palette;
    let (x, y) = app.mouse();
    if let Some((_, area)) = app.aux_drop_at(tab, x, y) {
        let area = area.inset(6.0, 6.0);
        frame.rect_clipped(area, RADIUS_ISLAND - 4.0, p.drop_target, area);
    }
    let (card, icon_x, cy) = super::draw_move_card(app, frame, tabs::aux_label(tab));
    icons::panel(frame, (icon_x + 6.0, cy), true, p.text_muted, card);
}

/// 拖出标签栏的终端标签：标出松开后放进的栏、插入处的竖线或拆出的那一半（同编辑区拖动标签），
/// 一张写着标签名的卡片跟着鼠标。
fn draw_tab_drop(app: &App, frame: &mut Frame<'_>) {
    use crate::app::terminal::groups::GroupDrop;
    if !app.terminal_tab_dragged_out() {
        return;
    }
    let p = &*app.palette;
    match app.terminal_tab_drop() {
        Some((GroupDrop::Into { at: Some(_), .. }, line)) => frame.rect(line, p.accent),
        Some((_, area)) => {
            let area = area.inset(6.0, 6.0);
            frame.rect_clipped(area, RADIUS_ISLAND - 4.0, p.drop_target, area);
        }
        None => {}
    }
    if let Some((drop, area)) = app.terminal_editor_drop() {
        match drop {
            crate::app::workspace::panes::TabDrop::Into { at: Some(_), .. } => {
                frame.rect(area, p.accent);
            }
            _ => {
                let area = area.inset(6.0, 6.0);
                frame.rect_clipped(area, RADIUS_ISLAND - 4.0, p.drop_target, area);
            }
        }
    }
    let tab = (app.dragged_terminal_id())
        .and_then(|id| app.terminal.tabs.iter().find(|tab| tab.id == id));
    let Some(tab) = tab else {
        return;
    };
    let name = super::ellipsize(frame, tab.label(), app.fonts.ui, 240.0);
    // 终端标签只能挪，不能复制：卡片上不注明按住 ⌥ 复制。
    let (card, icon_x, cy) = super::draw_move_card(app, frame, &name);
    icons::terminal(frame, (icon_x + 6.0, cy), p.text_muted, card);
}

/// 临时切换到终端配色执行 `f`，结束后恢复窗口配色。
fn with_terminal_palette<R>(app: &mut App, f: impl FnOnce(&mut App) -> R) -> R {
    let next = app.terminal_palette();
    let saved = std::mem::replace(&mut app.palette, next);
    let out = f(app);
    app.palette = saved;
    out
}

/// 绘制标签栏和内容区，查找条之外的部分。
///
/// 分栏时各栏依次换进来绘制，正在用的一栏最后画，它的按钮留在 `hits.terminal` 里。
fn draw_panel(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.palette);
    let term_palette = app.terminal_palette();
    let p = &*palette;
    for dock in Dock::ALL {
        let card = app.terminal_dock_card(dock);
        if card.w > 0.0 && card.h > 0.0 {
            let target_bg = if app.shown_aux_tab_in(dock).is_some() {
                p.editor_bg
            } else {
                term_palette.editor_bg
            };
            if let Some(bg) = app.terminal_dock_bg(dock, Some(target_bg)) {
                frame.surface(card, bg);
            }
        } else {
            app.terminal_dock_bg(dock, None);
        }
    }
    // 显示辅助标签的面板只画第一栏的标签栏，下面是标签的内容。
    let aux_groups: Vec<usize> = (Dock::ALL.into_iter())
        .filter(|&dock| app.shown_aux_tab_in(dock).is_some())
        .filter_map(|dock| app.terminal.dock_groups(dock).next())
        .collect();
    let cards = app.terminal_group_cards();
    let focused = app.terminal.group_at;
    let under = app.terminal_group_under_pointer();
    app.hits
        .terminal_groups
        .resize_with(app.terminal.group_count(), Vec::new);
    let groups: Vec<_> = app
        .terminal
        .panel_groups()
        .filter(|&at| {
            let card = cards[at];
            card.h > 0.0
                && card.w > 0.0
                && (aux_groups.contains(&at)
                    || app.shown_aux_tab_in(app.terminal.group_dock(at)).is_none())
        })
        .collect();
    let dock_fade = |app: &App, dock| {
        app.terminal
            .dock(dock)
            .theme_fade
            .map_or(1.0, |(_, _, clock)| clock.progress())
    };
    let previous = std::mem::take(&mut app.hits.terminal);
    for at in groups
        .iter()
        .copied()
        .filter(|&at| at != focused)
        .chain(groups.iter().copied().filter(|&at| at == focused))
    {
        // 悬停只画在鼠标所在的那一栏：各栏的按钮用的是同样的值。
        let hover = app.pointer.hover;
        let elsewhere = matches!(hover, Hover::TerminalHeader(_) | Hover::TerminalSplit(_));
        if elsewhere && under != Some(at) {
            app.pointer.hover = Hover::None;
        }
        let fade = dock_fade(app, app.terminal.group_dock(at));
        app.with_terminal_group(at, |app| {
            frame.with_opacity(fade, |frame| {
                if aux_groups.contains(&at) {
                    app.note_terminal_tabs();
                    let card = app.terminal_dock_card(app.terminal.group_dock(at));
                    draw_header(app, frame, card);
                } else {
                    with_terminal_palette(app, |app| draw_group(app, frame, cards[at]));
                }
            });
            app.hits.terminal_groups[at].clone_from(&app.hits.terminal);
        });
        app.pointer.hover = hover;
    }
    if !groups.contains(&focused) {
        app.hits.terminal = if app.terminal_in_editor() {
            previous
        } else {
            Vec::new()
        };
    }
    if app.docked_search_shown() {
        let dock = app.aux_tab_dock(crate::app::AuxTab::Result(None));
        frame.with_opacity(dock_fade(app, dock), |frame| {
            workspace::search_dialog::draw_dock(app, frame);
        });
    }
    if app.outline_tab_shown() {
        let dock = app.aux_tab_dock(crate::app::AuxTab::Outline);
        frame.with_opacity(dock_fade(app, dock), |frame| {
            workspace::outline::draw_outline(app, frame);
        });
    }
    if app.debug_tab_shown() {
        let dock = app.aux_tab_dock(crate::app::AuxTab::Debug);
        frame.with_opacity(dock_fade(app, dock), |frame| {
            debug::draw(app, frame);
        });
    }
    if app.problems_tab_shown() {
        let dock = app.aux_tab_dock(crate::app::AuxTab::Problems);
        frame.with_opacity(dock_fade(app, dock), |frame| {
            problems::draw(app, frame);
        });
    }
    // 分栏之间的分隔线，悬停或拖动时加深。
    let active = app.active_terminal_group_split();
    for (i, line) in app.terminal_group_dividers().into_iter().enumerate() {
        let color = if active == Some(i) {
            term_palette.accent
        } else {
            term_palette.border
        };
        frame.rect(line, color);
    }
}

/// 在当前编辑器窗格绘制其终端，共用网格、拆分和查找；终端面板的标签栏不绘制。
pub(in crate::view) fn draw_editor_terminal(app: &mut App, frame: &mut Frame<'_>) {
    let Some(id) = app
        .editor
        .active()
        .filter(|doc| doc.terminal)
        .map(|doc| doc.id)
    else {
        return;
    };
    let Some(at) =
        (0..app.terminal.group_count()).find(|&at| app.terminal.editor_at(at) == Some(id))
    else {
        return;
    };
    let focused = app.terminal.group_at == at && !app.panes.drawing_background;
    app.hits
        .terminal_groups
        .resize_with(app.terminal.group_count(), Vec::new);
    let previous = std::mem::take(&mut app.hits.terminal);
    app.with_terminal_group(at, |app| {
        with_terminal_palette(app, |app| {
            frame.surface(app.layout.editor, app.palette.editor_bg);
            draw_editor_rename(app, frame);
            draw_panes(app, frame);
            draw_find(app, frame);
        });
        app.hits.terminal_groups[at].clone_from(&app.hits.terminal);
    });
    if !focused {
        app.hits.terminal = previous;
    }
}

/// 编辑区中的终端标签正在改名时，在标签栏中该标签的位置绘制输入框。
fn draw_editor_rename(app: &mut App, frame: &mut Frame<'_>) {
    // 改名状态由各栏共用，只覆盖目标会话的标签。
    let Some(active) = app.terminal.tab().map(|tab| tab.id) else {
        return;
    };
    if app.terminal.rename.is_none() {
        return;
    }
    let Some(rect) = app
        .hits
        .tabs
        .iter()
        .find(|hit| Some(hit.index) == app.editor.active)
        .map(|hit| hit.tab)
    else {
        return;
    };
    let Some((id, mut field)) = app.terminal.rename.take_if(|(id, _)| *id == active) else {
        return;
    };
    let clip = rect.intersect(app.tabs.view);
    let caret = draw_tab_rename(app, frame, rect, clip, &mut field);
    app.terminal.rename = Some((id, field));
    app.hits
        .terminal
        .push((clip, HeaderHit::Tab(app.terminal.active)));
    if caret.is_some() {
        app.ime.cursor = caret;
    }
}

/// 绘制正在用的一栏（在 `card`）：标签栏、竖排标签列表和各个终端。
fn draw_group(app: &mut App, frame: &mut Frame<'_>, card: Rect) {
    app.note_terminal_tabs();
    draw_header(app, frame, card);
    let opacity = app
        .terminal
        .strip
        .position
        .opacity(app.config.terminal_vertical_tabs == Some(true));
    if opacity > 0.0 {
        frame.with_opacity(opacity, |frame| list::draw_list(app, frame));
    }
    draw_panes(app, frame);
    draw_find(app, frame);
}

/// 绘制当前终端标签的各个拆分：先画不在前台的，再画分隔线，最后画前台的。
fn draw_panes(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let focused = app.focus == Focus::Terminal && !app.panes.drawing_background;
    // 拆分过的标签：先画不在前台的终端，最后画前台的。
    let count = app.terminal.tab().map_or(1, |t| t.pane_count());
    let at = app.terminal.tab().map_or(0, |t| t.pane_at());
    for k in (0..count).filter(|&k| k != at) {
        app.with_terminal_pane(k, |app| draw_content(app, frame, false));
    }
    // 悬停或拖动的分隔线加深，与编辑区窗格的分隔线相同。
    let active = app.active_terminal_split();
    for (i, divider) in app.terminal_pane_dividers().into_iter().enumerate() {
        let color = if active == Some(i) {
            p.accent
        } else {
            p.border
        };
        frame.rect(divider.line, color);
    }
    // 不在用的栏里的终端不显示成有焦点的样子。
    draw_content(app, frame, focused && !app.terminal.borrowed());
}

/// 绘制前台终端的内容：网格、命令块、选区、光标和滚动条。
fn draw_content(app: &mut App, frame: &mut Frame<'_>, focused: bool) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let card = app.terminal_content_card();

    let grid = app.terminal_grid();
    if let Some(error) = &app.terminal.error {
        let row = Rect::new(grid.x, grid.y, grid.w, app.fonts.terminal_line_height);
        ui_text(frame, app, grid.x, row, error, p.error, grid);
        return;
    }
    if app.terminal.tabs.is_empty()
        && let Some(host) = app.terminal_awaited_host()
    {
        let row = Rect::new(grid.x, grid.y, grid.w, app.fonts.terminal_line_height);
        let note = t!("terminal-preparing", host = host.as_str());
        ui_text(frame, app, grid.x, row, &note, p.text_dim, grid);
        return;
    }
    // 滚动条：先取显示状态（同时记下滚动位置），滑块最后绘制，压在吸顶的命令行上面。
    let bar = app.terminal_scrollbar().map(|(track, scroll, content)| {
        let thumb = scrollbar_thumb(track, scroll, content);
        let id = app.terminal.tab().map_or(0, |t| u64::from(t.id));
        let look = app.scrollbar_look(ScrollArea::Terminal, id, scroll, thumb.map(|_| track));
        (thumb, look)
    });
    let Some(tab) = app.terminal.tab() else {
        return;
    };

    let (cell, lh) = (app.metrics.terminal_cell, app.fonts.terminal_line_height);
    let (ascent, descent) = (app.metrics.terminal.ascent, app.metrics.terminal.descent);
    let colors = Colors {
        p,
        reverse: tab.modes.has(Modes::REVERSE),
        min: app.terminal_contrast(),
        bright: app.config.terminal_bold_is_bright == Some(true),
    };
    // 整屏反色时默认底色同样反转；标签栏属于面板，不反转。
    if colors.reverse {
        let top = card.y + header_height(card);
        let content = Rect::new(card.x, top, card.w, card.bottom() - top);
        frame.rect(content, colors.default_bg());
    }
    let find = app.terminal.find.as_ref().filter(|f| f.tab == tab.id);
    let jumped = tab
        .jump
        .and_then(|id| tab.blocks.iter().find(|b| b.id == id));
    let mut cursor_y = None;
    // 色带和文字裁到内容区域：滚动时最上面和最下面的行只露出一部分。
    let view = app.terminal_view();
    let band_clip = Rect::new(card.x, view.y, card.w, view.h);
    let (first, origin) = app.terminal_origin();
    let count = tab.grid_rows() as u64 + 2;
    if !tab.images.is_empty() {
        draw_images(frame, tab, grid, view, (cell, lh), (first, origin), true);
    }
    for (r, view_row) in tab.rows_from(first, count).into_iter().enumerate() {
        let y = origin + r as f32 * lh;
        if y >= view.bottom() {
            break;
        }
        let row = Rect::new(grid.x, y, grid.w, lh);
        draw_band(app, frame, tab, view_row, row, band_clip);
        let number = match view_row {
            ViewRow::Line(number) => number,
            ViewRow::Fold(block, hidden) => {
                draw_fold(app, frame, row, (block, hidden), view);
                continue;
            }
        };
        if number == tab.history.1 + u64::from(tab.cursor.row) {
            cursor_y = Some(y);
        }
        let Some(line) = tab.line(number) else {
            continue;
        };
        // ⌘↑ ⌘↓ 跳到的命令行、选区和查找的匹配：绘制在样式的底色之上、字的下面。
        let mut marks = Vec::new();
        if jumped.is_some_and(|b| b.command == number) {
            marks.push((0, usize::from(tab.size.cols), p.current_line));
        }
        if let Some((start, end)) = tab.selected_cols(number) {
            let selection = if focused {
                p.selection
            } else {
                p.selected_inactive
            };
            marks.push((start, end.min(usize::from(tab.size.cols)), selection));
        }
        // 匹配绘制在选区之上：当前匹配同时也是选区，否则无法与其他匹配区分。
        if let Some(find) = find {
            // 匹配按位置升序排列：二分查找与这一行相交的第一处，每帧开销与匹配总数无关。软换行的
            // 匹配可能跨多行。
            let first = find.matches.partition_point(|(_, end)| end.line < number);
            let here = find.matches[first..]
                .iter()
                .take_while(|(start, _)| start.line <= number);
            for (i, &(start, end)) in (first..).zip(here) {
                let color = if find.current == Some(i) {
                    p.search_current
                } else {
                    p.search_match
                };
                let from = if start.line == number { start.col } else { 0 };
                let to = if end.line == number {
                    end.col
                } else {
                    usize::from(tab.size.cols)
                };
                marks.push((from, to, color));
            }
        }
        let baseline = baseline_in(row, ascent, descent);
        draw_line(app, frame, &colors, line, row, baseline, &marks, view);
        // 按住 ⌘ 时鼠标下的链接：强调色的下划线。
        if let Some(link) = app
            .terminal
            .link
            .as_ref()
            .filter(|l| l.tab == tab.id && l.line == number)
        {
            let under = Rect::new(
                grid.x + link.start as f32 * cell,
                baseline + 2.0,
                (link.end - link.start) as f32 * cell,
                1.0,
            );
            frame.rect_clipped(under, 0.0, p.accent, view);
        }
        if let Some(block) = tab.block_at(number).map(|i| &tab.blocks[i])
            && block.command == number
        {
            draw_outcome(app, frame, block, line, row, view);
        }
    }
    if !tab.images.is_empty() {
        draw_images(frame, tab, grid, view, (cell, lh), (first, origin), false);
    }
    if let Some(block) = tab.sticky() {
        draw_sticky(app, frame, tab, &colors, block, card);
    }
    if let Some(find) = find {
        draw_find_marks(frame, app, tab, find, card, view);
    }
    if let Some((Some(thumb), look)) = bar {
        draw_thumb(frame, p, thumb, look);
    }
    if tab.ended.is_some() || app.terminal.crashed {
        // 往上翻着时看不到最后一行，也不写说明；↩ 仍然可以重新启动。
        if let Some(y) = cursor_y {
            let blank = (tab.rows.get(usize::from(tab.cursor.row)))
                .is_none_or(|line| line.trimmed().is_empty());
            let y = (y + if blank { 0.0 } else { lh }).min(view.bottom() - lh);
            let row = Rect::new(grid.x, y, grid.w, lh);
            draw_end_notice(app, frame, row, view);
        }
        return;
    }

    // 往上翻着时光标不在可见范围里。
    let Some(y) = cursor_y else {
        return;
    };
    let cursor = tab.cursor;
    let Some(line) = tab.rows.get(usize::from(cursor.row)) else {
        return;
    };
    let x = grid.x + f32::from(cursor.col) * cell;
    let at = Rect::new(
        x,
        y,
        cell * width_at(line, usize::from(cursor.col)) as f32,
        lh,
    );
    // 同类终端共用焦点枚举，组字层只属于实际持有焦点的栏或拆分终端。
    let preedit = if focused {
        app.preedit_at(Focus::Terminal)
    } else {
        ""
    };
    let start = preedit_x(x, preedit, cell, view.right());
    let mut anchor = start;
    if !preedit.is_empty() {
        let baseline = baseline_in(at, ascent, descent);
        anchor = draw_preedit(app, frame, (start, y), baseline, view).unwrap_or(start);
    } else if cursor.visible && tab.settle.is_none() {
        draw_cursor(app, frame, &colors, tab, at, focused, view);
    }
    if focused {
        // 候选窗对齐组字中的光标，没有光标时对齐组字文字的左边；超出左边界时对齐可见范围。
        app.ime.cursor = Some(Rect::new(anchor.max(view.x), y, cell, lh));
    }
}

/// 命令块的颜色：成功绿、失败红、还在运行灰；还没运行（在敲命令、空回车）的不绘制。
fn band_color(p: &Palette, block: &Block) -> Option<Color> {
    block.output?;
    Some(match block.exit {
        _ if block.running() => p.text_dim,
        Some(0) => p.git_added.alpha(SUCCESS_BAND_ALPHA),
        Some(_) => p.error,
        None => p.text_dim,
    })
}

/// 网格左边这一行的色带。
///
/// 一块的第一行上面、最后一行下面各缩进 2 逻辑像素，相邻的两块不连成一条。
fn draw_band(app: &App, frame: &mut Frame<'_>, tab: &TermTab, row: ViewRow, at: Rect, card: Rect) {
    let index = match row {
        ViewRow::Fold(block, _) => Some(block),
        ViewRow::Line(line) => tab.block_at(line),
    };
    let Some(block) = index.map(|i| &tab.blocks[i]) else {
        return;
    };
    let Some(color) = band_color(&app.palette, block) else {
        return;
    };
    let line = row.line(tab);
    let last = match row {
        ViewRow::Fold(..) => true,
        ViewRow::Line(line) => line + 1 == tab.block_end(block),
    };
    let top = if line == block.prompt { 2.0 } else { 0.0 };
    let bottom = if last { 2.0 } else { 0.0 };
    let lit = index.is_some_and(|i| app.pointer.hover == Hover::TerminalBlock(BlockHit::Band(i)));
    let (w, color) = if lit {
        (MARK_W + 1.0, color.alpha(1.0))
    } else {
        (MARK_W, color)
    };
    let bar = Rect::new(card.x + BAND_X, at.y + top, w, at.h - top - bottom);
    frame.rect_clipped(bar, 0.0, color, card);
}

/// 折起来的输出：一行「⋯ 1 284 行」，鼠标悬停（点击可展开）时颜色更亮。
///
/// 界面字体的空格很窄，三段分开绘制、中间留固定空隙，避免挤在一起。
fn draw_fold(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
    (block, hidden): (usize, u64),
    clip: Rect,
) {
    let p = &*app.palette;
    let lit = app.pointer.hover == Hover::TerminalBlock(BlockHit::Band(block));
    let (fill, color) = if lit {
        (p.selected, p.text)
    } else {
        (p.hover, p.text_muted)
    };
    let count = group_digits(hidden);
    let unit = t!("terminal-folded-lines-unit", count = hidden);
    let parts = ["⋯", count.as_str(), unit.as_str()];
    // 三段之间的空隙（逻辑像素），最后一段后面不留。
    let gaps = [6.0, 3.0, 0.0];
    let widths = parts.map(|part| frame.measure(Font::ui(app.fonts.ui), part));
    let pad = 8.0;
    let w = pad * 2.0 + widths.iter().sum::<f32>() + gaps.iter().sum::<f32>();
    let pill = Rect::new(row.x, row.y + 2.0, w, row.h - 4.0);
    frame.rect_clipped(pill, RADIUS_ROW, fill, clip);
    let mut x = row.x + pad;
    for ((part, width), gap) in parts.iter().zip(widths).zip(gaps) {
        ui_text(frame, app, x, row, part, color, clip);
        x += width + gap;
    }
}

/// 数字按三位一组用空格分开：`1 284`。
fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// 命令行右边淡淡的结果：`✓ 12.4 s`、`✗ 1  0.8 s`。
///
/// 成功又不到一秒的不写；右边放不下（提示符
/// 本身写到了右边）时也不写。
fn draw_outcome(
    app: &App,
    frame: &mut Frame<'_>,
    block: &Block,
    line: &Line,
    row: Rect,
    clip: Rect,
) {
    let p = &*app.palette;
    let Some(exit) = block.exit.filter(|_| block.output.is_some()) else {
        return;
    };
    let duration = (block.duration)
        .filter(|&ms| ms >= MIN_SHOWN_DURATION)
        .map(format_duration);
    if exit == 0 && block.duration.is_none_or(|d| d < 1000) {
        return;
    }
    let code = (exit != 0).then(|| exit.to_string());
    let measure = |frame: &mut Frame<'_>, s: &str| frame.measure(Font::ui(app.fonts.ui), s);
    let icon = 10.0;
    let code_w = code.as_deref().map_or(0.0, |c| measure(frame, c) + 4.0);
    let time_w = duration.as_deref().map_or(0.0, |d| measure(frame, d) + 8.0);
    let w = icon + code_w + time_w;
    let x = row.right() - w - 4.0;
    let used =
        cells(line.trimmed()).map(|(_, w)| w).sum::<usize>() as f32 * app.metrics.terminal_cell;
    if row.x + used + 2.0 * app.metrics.terminal_cell > x {
        return;
    }
    let center = (x + icon / 2.0, row.y + row.h / 2.0);
    let color = if exit == 0 { p.git_added } else { p.error };
    if exit == 0 {
        icons::check(frame, center, 8.0, color, clip);
    } else {
        icons::close(frame, center, 6.0, color, clip);
    }
    let mut tx = x + icon + 4.0;
    if let Some(code) = &code {
        ui_text(frame, app, tx, row, code, color, clip);
        tx += code_w;
    }
    if let Some(duration) = &duration {
        ui_text(frame, app, tx + 4.0, row, duration, p.text_dim, clip);
    }
}

/// 吸顶的命令行：网格第一行在一条命令的输出里时，把那条命令那一行盖在最上面，下面带阴影。
///
/// 那一行还没取回来时写 shell 报的命令行。
fn draw_sticky(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    colors: &Colors<'_>,
    index: usize,
    card: Rect,
) {
    let p = &*app.palette;
    let grid = app.terminal_grid();
    let lh = app.fonts.terminal_line_height;
    let block = &tab.blocks[index];
    // 紧贴标签栏；下一条命令的提示符上来时文字随底色的下沿一起往上走。
    let band = app.terminal_sticky_band();
    let covered = frame.covered(band, 0.0);
    // 阴影只落在内容上：扩散到标签栏会使标签下方的留白看起来比上方窄。
    let content = Rect::new(card.x, band.y, card.w, card.bottom() - band.y);
    frame.within(content, |frame| {
        frame.shadow(band, 0.0, 6.0, 0.0, p.shadow, Some(covered));
    });
    frame.surface_clipped(band, 0.0, colors.default_bg(), card);
    let row = Rect::new(grid.x, band.bottom() - lh, grid.w, lh);
    let clip = Rect::new(grid.x, band.y, grid.w, band.h);
    if app.pointer.hover == Hover::TerminalBlock(BlockHit::Sticky) {
        let hover = Rect::new(grid.x - 4.0, row.y, grid.w + 4.0, lh);
        frame.rect_clipped(hover, RADIUS_ROW, p.hover, band);
    }
    if let Some(color) = band_color(p, block) {
        let bar = Rect::new(card.x + BAND_X, row.y + 2.0, MARK_W, lh - 4.0);
        frame.rect_clipped(bar, 0.0, color, band);
    }
    let baseline = baseline_in(
        row,
        app.metrics.terminal.ascent,
        app.metrics.terminal.descent,
    );
    match tab.sticky_line(index) {
        Some(line) => {
            draw_line(app, frame, colors, line, row, baseline, &[], clip);
            draw_outcome(app, frame, block, line, row, clip);
        }
        None => {
            // 命令行还没取到时用块里记的命令，字体与取到后的一行相同，不在两者之间跳变。
            let text = format!("$ {}", block.text);
            let font = Font::new(winc_theme::TERMINAL_FONT, app.fonts.terminal);
            frame.text(font, (grid.x, baseline), &text, p.text_muted, clip);
        }
    }
}

/// 终端工具栏：横向模式左侧为标签，竖向模式左侧为运行配置；面板操作固定在右侧。
fn draw_header(app: &mut App, frame: &mut Frame<'_>, card: Rect) {
    app.note_stop_button();
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let header = Rect::new(card.x, card.y, card.w, header_height(card));
    let y = card.y + (header.h - TAB_H) / 2.0;
    // 标签栏与窗口顶栏控件在纵向重叠时才让位：右侧让给窗口按钮，左侧让给侧栏开关。
    let overlaps_header = |rect: Rect| rect.y < header.bottom() && rect.bottom() > header.y;
    let toggle = app.layout.sidebar_button;
    let tab_start = card.x + tab_inset(card);
    let left = if overlaps_header(toggle) && toggle.right() > card.x {
        tab_start.max(toggle.right() + TAB_GAP)
    } else {
        tab_start
    };
    let controls = app.layout.controls;
    let end = if controls.w > 0.0 && overlaps_header(controls) && controls.x < header.right() {
        controls.x - TAB_GAP
    } else {
        header.right()
    };
    // 按钮的尺寸和间距与编辑区标签栏相同；标签放不下时「+」紧贴右边的按钮。
    let button_y = card.y + (header.h - BUTTON) / 2.0;
    // 分栏时面板的按钮（运行配置、最大化、换位置、收起）只放在挨着面板右上角的那一栏，
    // 其他栏的右端只有拆分。
    let dock = app.terminal.group_dock(app.terminal.group_at);
    // 显示辅助标签时没有可用的终端：不显示「+」、选 shell、拆分、移到编辑器标签和运行配置，
    // 只有「在对话框中打开」（「搜索」标签）或「全部展开」「全部折叠」（大纲）、最大化、移动
    // 辅助标签和收起。
    let aux = app.aux_tab_shown_in_group(app.terminal.group_at);
    let shown_aux = app.shown_aux_tab_in(dock).filter(|_| aux);
    let actions = aux || app.terminal_panel_actions_here();
    let vertical = !aux && app.terminal_tab_list().is_some();
    let slot = BUTTON + TAB_GAP;
    let hide = Rect::new(end - BUTTONS_END - BUTTON, button_y, BUTTON, BUTTON);
    // 两侧面板都在用时不显示换位置：各终端分别移到另一侧面板。辅助标签总能整体移过去。
    let position = (aux || !app.terminal.other_dock_in_use())
        .then(|| Rect::new(hide.x - slot, button_y, BUTTON, BUTTON));
    let buttons_x = position.map_or(hide.x, |position| position.x);
    let reopen_shown = shown_aux == Some(crate::app::AuxTab::Result(None));
    let fold_shown =
        shown_aux == Some(crate::app::AuxTab::Outline) && !app.panels.outline.items.is_empty();
    // 能选的 shell 不止一个时，「+」右边是选 shell 的按钮。
    let shell_menu = !aux && app.terminal_menu_shown();
    let has_aux_tabs = app.aux_tab_group(app.terminal.group_at);
    let tabs = match vertical {
        true if has_aux_tabs => TABS_KEPT,
        true => 0.0,
        false => TABS_KEPT + slot * f32::from(u8::from(shell_menu)),
    };
    let fixed = slot * f32::from(u8::from(reopen_shown || fold_shown)) + tabs;
    // 面板窄时依次省去拆分、移到编辑器标签、最大化，给标签留出 `TABS_KEPT`。
    let spare = buttons_x - TAB_GAP - left - fixed;
    let kept = ((spare / slot).floor().max(0.0) as usize).min(3);
    let mut x = buttons_x;
    let mut next = |shown: bool| {
        shown.then(|| {
            x -= slot;
            Rect::new(x, button_y, BUTTON, BUTTON)
        })
    };
    let maximize = next(kept >= 1);
    let editor = next(!aux && kept >= 2);
    let split = match actions {
        true => next(!aux && kept >= 3),
        false => Some(hide),
    };
    let tools_x = split.map_or(x, |split| split.x);
    // 显示「搜索」标签时最左边的按钮是「在对话框中打开」，显示大纲时是「全部展开」「全部折叠」。
    let reopen =
        (reopen_shown || fold_shown).then(|| Rect::new(tools_x - slot, button_y, BUTTON, BUTTON));
    let tools_x = reopen.map_or(tools_x, |r| r.x);
    // 横向标签时运行按钮靠右，先算出位置以留出标签栏宽度；竖向标签时运行按钮紧跟在左侧辅助标签
    // 之后，等辅助标签绘制完取得 `new_x` 再排布，避免与搜索、书签、调试等辅助标签重叠。
    let run = match actions && !aux && !vertical {
        true => run_buttons(app, frame, left, tools_x - TAB_GAP, button_y),
        false => None,
    };
    // 标签和「+」放得下的宽度。
    let rest = if vertical {
        tools_x
    } else {
        run.map_or(tools_x, |[menu, ..]| menu.x)
    } - TAB_GAP;
    let room = rest - left;
    let room = if vertical || aux {
        room
    } else if shell_menu {
        room - 2.0 * (TAB_GAP + BUTTON)
    } else {
        room - TAB_GAP - BUTTON
    };
    let area = Rect::new(left, header.y, room.max(0.0), header.h).intersect(header);
    let (new_x, mut hits) = tabs::draw_header_tabs(app, frame, area, y);
    let aux_separator = vertical && new_x > left;
    let run = run.or_else(|| {
        (actions && !aux && vertical).then(|| {
            let run_left = if aux_separator { new_x + 11.0 } else { new_x };
            run_buttons(app, frame, run_left, tools_x - TAB_GAP, button_y)
        })?
    });
    if aux_separator && run.is_some() {
        let rule_h = 14.0;
        let rule_y = card.y + (header.h - rule_h) / 2.0;
        frame.rect_clipped(
            Rect::new(new_x + 4.0, rule_y, 1.0, rule_h),
            0.0,
            p.separator,
            header,
        );
    }
    if !vertical && !aux {
        let new = Rect::new(new_x, button_y, BUTTON, BUTTON);
        if app.pointer.hover == Hover::TerminalHeader(HeaderHit::New) {
            frame.rect_clipped(new, RADIUS_ROW, p.hover, header);
        }
        icons::plus(
            frame,
            (new.x + BUTTON / 2.0, new.y + BUTTON / 2.0),
            9.0,
            p.text_muted,
            header,
        );
        hits.push((new, HeaderHit::New));
        if shell_menu {
            use crate::app::MenuButton;
            let menu = Rect::new(new.right() + TAB_GAP, button_y, BUTTON, BUTTON);
            let on = app.pointer.hover == Hover::TerminalHeader(HeaderHit::ShellMenu);
            let open = app.overlays.menu_button == Some(MenuButton::TerminalShells);
            draw_button(frame, p, menu, header, on, open);
            let direction = icons::Direction::Down;
            icons::chevron(frame, center(menu), 8.0, direction, p.text_muted, header);
            hits.push((menu, HeaderHit::ShellMenu));
        }
    }

    if let Some(reopen) = reopen.filter(|_| reopen_shown) {
        let on = app.pointer.hover == Hover::TerminalHeader(HeaderHit::SearchDialog);
        draw_button(frame, p, reopen, header, on, false);
        icons::external(frame, center(reopen), p.text_muted, header);
        hits.push((reopen, HeaderHit::SearchDialog));
    }
    if let Some(fold) = reopen.filter(|_| fold_shown) {
        let on = app.pointer.hover == Hover::TerminalHeader(HeaderHit::OutlineFold);
        draw_button(frame, p, fold, header, on, false);
        workspace::outline::draw_fold_icon(app, frame, fold, header);
        hits.push((fold, HeaderHit::OutlineFold));
    }

    // 拆分当前的终端：面板在下方时左右排，在右侧时上下排，图标画的是拆开以后的排法。
    if let Some(split) = split {
        if app.pointer.hover == Hover::TerminalHeader(HeaderHit::Split) {
            frame.rect_clipped(split, RADIUS_ROW, p.hover, header);
        }
        if app.terminal_group_right() {
            icons::single_column(frame, center(split), p.text_muted, header);
        } else {
            icons::split(frame, center(split), p.text_muted, header);
        }
        hits.push((split, HeaderHit::Split));
    }
    if !actions {
        app.hits.terminal = hits;
        return;
    }

    if let Some(editor) = editor {
        let enabled = app.terminal.tab().is_some();
        let hovered = enabled && app.pointer.hover == Hover::TerminalHeader(HeaderHit::Editor);
        draw_button(frame, p, editor, header, hovered, false);
        let color = if enabled { p.text_muted } else { p.text_dim };
        icons::to_editor(
            frame,
            center(editor),
            app.terminal_group_right(),
            color,
            header,
        );
        if enabled {
            hits.push((editor, HeaderHit::Editor));
        }
    }

    // 最大化或还原面板，图标绘制的是点下去以后的样子。
    if let Some(maximize) = maximize {
        if app.pointer.hover == Hover::TerminalHeader(HeaderHit::Maximize) {
            frame.rect_clipped(maximize, RADIUS_ROW, p.hover, header);
        }
        if app.terminal.dock(dock).maximized {
            icons::shrink(frame, center(maximize), p.text_muted, header);
        } else {
            icons::expand(frame, center(maximize), p.text_muted, header);
        }
        hits.push((maximize, HeaderHit::Maximize));
    }

    // 切换面板的位置（编辑区右边或下面）；显示辅助标签时把辅助标签整体移到另一个辅助栏。图标
    // 绘制的是点下去以后的位置。
    if let Some(position) = position {
        if app.pointer.hover == Hover::TerminalHeader(HeaderHit::Position) {
            frame.rect_clipped(position, RADIUS_ROW, p.hover, header);
        }
        let center = (position.x + BUTTON / 2.0, position.y + BUTTON / 2.0);
        let right = match shown_aux {
            Some(tab) => app.aux_tab_right(tab),
            None => app.terminal_group_right(),
        };
        icons::panel(frame, center, !right, p.text_muted, header);
        hits.push((position, HeaderHit::Position));
    }

    // 最右端：收起面板，箭头朝面板收进去的那一边。
    if app.pointer.hover == Hover::TerminalHeader(HeaderHit::Hide) {
        frame.rect_clipped(hide, RADIUS_ROW, p.hover, header);
    }
    let toward = if app.terminal_group_right() {
        icons::Direction::Right
    } else {
        icons::Direction::Down
    };
    let center = (hide.x + BUTTON / 2.0, hide.y + BUTTON / 2.0);
    icons::collapse(frame, center, toward, p.text_muted, header);
    hits.push((hide, HeaderHit::Hide));
    if let Some(run) = run {
        draw_run_buttons(app, frame, run, header, &mut hits);
    }
    app.hits.terminal = hits;
}

/// 配置名按钮最宽多少（逻辑像素），约容纳 8 个汉字；更长的名字截短。
const RUN_NAME_MAX: f32 = 104.0;

/// 配置名按钮中文字之外的宽度（逻辑像素）：左边距 8、下拉箭头及其边距 20。
pub(super) const RUN_NAME_CHROME: f32 = 28.0;

/// 留给标签和「+」的最小宽度（逻辑像素），约容纳两个标签；放不下配置名时只保留下拉箭头。
const RUN_TABS_MIN: f32 = 240.0;

/// 返回配置名按钮的宽度：`name` 是名字的宽度，`room` 是标签栏可用的总宽度。
///
/// 面板窄时只保留下拉箭头，配置名可在菜单中看到；再窄时返回 `None`，用命令面板运行。
pub(super) fn run_menu_width(name: f32, room: f32) -> Option<f32> {
    run_menu_space(name, room, RUN_TABS_MIN)
}

fn run_menu_space(name: f32, room: f32, title: f32) -> Option<f32> {
    let buttons = (BUTTON + TAB_GAP) * 2.0;
    // 向上取整：绘制时从按钮宽度减回文字宽度，浮点误差不能让放得下的名字被截短。
    let full = name.min(RUN_NAME_MAX).ceil() + RUN_NAME_CHROME;
    [full, BUTTON]
        .into_iter()
        .find(|menu| room - menu - buttons >= title)
}

/// 运行配置的按钮在标签栏上的位置（配置名，运行，停止）。
///
/// 还没有配置时只有运行按钮，点击后生成配置文件。没有打开目录或太窄时没有按钮。
/// 停止按钮只在运行时出现。竖向模式靠左排列，配置名和运行按钮位置固定；横向模式靠右排列，
/// 停止按钮出现时向左让位。
fn run_buttons(app: &App, frame: &mut Frame<'_>, left: f32, end: f32, y: f32) -> Option<[Rect; 3]> {
    app.editor.root()?;
    let vertical = app.terminal_tab_list().is_some();
    let shown = app
        .terminal
        .strip
        .position
        .share(app.config.terminal_vertical_tabs == Some(true));
    let last = Rect::new(end - BUTTON, y, BUTTON, BUTTON);
    let Some(config) = app.run.current() else {
        let (title, button) = if vertical {
            (
                0.0,
                Rect::new(last.x + (left - last.x) * shown, y, BUTTON, BUTTON),
            )
        } else {
            (RUN_TABS_MIN, last)
        };
        return (end - left - BUTTON >= title).then_some([button; 3]);
    };
    let name = frame.measure(Font::ui(app.fonts.ui), &app.run.label(config));
    if vertical {
        let full = run_menu_space(name, end - left, 0.0)?;
        let stop_share = app.terminal.strip.stop_share(app.run_config_running());
        let spare = (1.0 - stop_share) * (BUTTON + TAB_GAP);
        let top = run_menu_width(name, end - left + spare).unwrap_or(BUTTON);
        let width = top + (full - top) * shown;
        let menu = Rect::new(left, y, width, BUTTON);
        let start = Rect::new(menu.right() + TAB_GAP, y, BUTTON, BUTTON);
        let stop = Rect::new(start.right() + TAB_GAP, y, BUTTON, BUTTON);
        let end_x = start.right() + stop_share * (TAB_GAP + BUTTON);
        let shift = (end - end_x).max(0.0) * (1.0 - shown);
        return Some([menu, start, stop].map(|rect| Rect {
            x: rect.x + shift,
            ..rect
        }));
    }
    // 停止按钮出现、消失时，运行按钮、配置名和标签跟着滑动。
    let share = app.terminal.strip.stop_share(app.run_config_running());
    let start = Rect::new(last.x - share * (TAB_GAP + BUTTON), y, BUTTON, BUTTON);
    // `run_menu_width` 按运行、停止两个按钮算：没有停止按钮时多出一个的位置。
    let spare = (1.0 - share) * (BUTTON + TAB_GAP);
    let menu = run_menu_width(name, end - left + spare)?;
    let menu = Rect::new(start.x - TAB_GAP - menu, y, menu, BUTTON);
    Some([menu, start, last])
}

/// 绘制运行配置的按钮：配置名和下拉箭头，运行（运行中是重新运行），停止（运行中才有）。
fn draw_run_buttons(
    app: &App,
    frame: &mut Frame<'_>,
    [menu, start, stop]: [Rect; 3],
    header: Rect,
    hits: &mut Vec<(Rect, HeaderHit)>,
) {
    use crate::app::MenuButton;
    use crate::app::terminal::run::RunButton;
    let p = &*app.palette;
    let hovered = |button| app.pointer.hover == Hover::TerminalHeader(HeaderHit::Run(button));
    let center = |rect: Rect| (rect.x + BUTTON / 2.0, rect.y + BUTTON / 2.0);
    let Some(config) = app.run.current() else {
        let on = hovered(RunButton::Start);
        draw_button(frame, p, start, header, on, false);
        let color = if on { p.text } else { p.text_muted };
        icons::play(frame, center(start), color, header);
        hits.push((start, HeaderHit::Run(RunButton::Start)));
        return;
    };
    let running = app.run_config_running();
    let open = app.overlays.menu_button == Some(MenuButton::RunConfigs);

    draw_button(frame, p, menu, header, hovered(RunButton::Menu), open);
    let color = if open || hovered(RunButton::Menu) {
        p.text
    } else {
        p.text_muted
    };
    let arrow = if menu.w > BUTTON {
        let room = menu.w - RUN_NAME_CHROME;
        let label = app.run.label(config);
        let name = ellipsize(frame, &label, app.fonts.ui, room);
        ui_text(frame, app, menu.x + 8.0, menu, &name, color, menu);
        (menu.right() - 12.0, menu.y + menu.h / 2.0)
    } else {
        center(menu)
    };
    icons::chevron(frame, arrow, 8.0, icons::Direction::Down, color, menu);
    hits.push((menu, HeaderHit::Run(RunButton::Menu)));

    draw_button(frame, p, start, header, hovered(RunButton::Start), false);
    if running {
        icons::refresh(frame, center(start), p.git_added, header);
    } else {
        icons::play(frame, center(start), p.git_added, header);
    }
    hits.push((start, HeaderHit::Run(RunButton::Start)));

    // 淡出期间不再响应点击。
    let share = app.terminal.strip.stop_share(running);
    frame.with_opacity(share, |frame| {
        let on = running && hovered(RunButton::Stop);
        draw_button(frame, p, stop, header, on, false);
        icons::stop(frame, center(stop), p.error, header);
    });
    if running {
        hits.push((stop, HeaderHit::Run(RunButton::Stop)));
    }
}

/// 终端面板和编辑器标签共用的改名输入框，返回可见的光标范围。
fn draw_tab_rename(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    field: &mut TextField,
) -> Option<Rect> {
    let p = &*app.palette;
    workspace::top_bar::draw_tab_fill(frame, p, rect, true, false, clip);
    let focused = app.focus == Focus::TerminalRename;
    let field_rect = rect.inset(3.0, 3.0);
    let area = field_rect.inset(6.0, 0.0);
    let caret = frame.within(clip, |frame| {
        field_box(app, frame, field_rect, p.tab_fill, focused, false);
        draw_bar_field(app, frame, area, field, "", focused)
    });
    caret
        .map(|caret| caret.intersect(clip))
        .filter(|caret| caret.w > 0.0 && caret.h > 0.0)
}

/// 第 `i` 个终端标签：底色、名字、未查看的命令结束小点、关闭按钮，记录各处的命中区域。
///
/// 正在改这个标签的名字（`rename`）时名字换成输入框，返回输入框的光标。
fn draw_terminal_tab(
    app: &App,
    frame: &mut Frame<'_>,
    i: usize,
    rect: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, HeaderHit)>,
    rename: Option<&mut (u16, TextField)>,
) -> Option<Rect> {
    let p = &*app.palette;
    let tab = &app.terminal.tabs[i];
    if let Some((_, field)) = rename.filter(|(id, _)| *id == tab.id) {
        hits.push((rect.intersect(clip), HeaderHit::Tab(i)));
        return draw_tab_rename(app, frame, rect, clip, field);
    }
    let active = i == app.terminal.active && !app.aux_tab_shown_in_group(app.terminal.group_at);
    let hovered = matches!(app.pointer.hover, Hover::TerminalHeader(HeaderHit::Tab(j) | HeaderHit::Close(j)) if j == i);
    // 字色和编辑区的标签一样：正在看的用正文色，不管焦点在不在面板上。
    let color = match (active, tab.ended.is_some()) {
        (_, true) => p.text_dim,
        (true, _) => p.text,
        _ => p.text_muted,
    };
    // 不在用的一栏正在看的标签：底色一半深、字色淡一些，与编辑区不在前台的窗格相同，看得出
    // 正在用的是哪一栏。
    if active && app.terminal.borrowed() {
        let fill = p.tab_fill.alpha(p.tab_fill.a * 0.5);
        frame.rect_clipped(rect, RADIUS_TAB, fill, clip);
        let color = if tab.ended.is_some() {
            p.text_dim
        } else {
            p.text_muted
        };
        draw_tab_label(app, frame, rect, clip, tab.label(), TAB_TEXT_X, color);
    } else {
        draw_tab(
            app,
            frame,
            rect,
            clip,
            (tab.label(), TAB_TEXT_X),
            (active, hovered),
            color,
        );
    }
    // 名字左边垂直居中的圆点，颜色见 [`mark_color`]，横向位置与编辑区标签的图标对齐。
    if let Some(dot) = tab.group_mark().map(|mark| mark_color(p, mark)) {
        let at = Rect::new(
            rect.x + 10.0,
            rect.y + (rect.h - TAB_DOT) / 2.0,
            TAB_DOT,
            TAB_DOT,
        );
        frame.rect_clipped(at, TAB_DOT / 2.0, dot, clip);
    }
    let close = workspace::top_bar::tab_close(rect);
    if active || hovered {
        let on = app.pointer.hover == Hover::TerminalHeader(HeaderHit::Close(i));
        workspace::top_bar::draw_tab_close(frame, p, close, on, clip);
    }
    // 移出标签栏、被裁掉的部分无法点击。
    hits.push((close.intersect(clip), HeaderHit::Close(i)));
    hits.push((rect.intersect(clip), HeaderHit::Tab(i)));
    None
}

/// 标签上状态点的颜色：等用户处理为警示色，失败、出错为红色，完成了还没看为强调色，有程序在
/// 运行为灰色。
pub(super) fn mark_color(p: &Palette, mark: crate::app::terminal::TabMark) -> Color {
    use crate::app::terminal::TabMark;
    match mark {
        TabMark::Blocked => p.warning,
        TabMark::Failed => p.error,
        TabMark::Finished => p.accent,
        TabMark::Busy => p.text_dim,
    }
}

/// 一个标签的底（与编辑区的标签相同）和名字，名字放不下时省略。
///
/// 参数 `(active, hovered)` 为真时分别是正在看的标签、鼠标悬停的标签。
fn draw_tab(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    (label, text_x): (&str, f32),
    (active, hovered): (bool, bool),
    color: Color,
) {
    workspace::top_bar::draw_tab_fill(frame, &app.palette, rect, active, hovered, clip);
    draw_tab_label(app, frame, rect, clip, label, text_x, color);
}

/// 标签 `rect` 上的名字 `label`：路径截掉中间，其余截掉末尾。
fn draw_tab_label(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    label: &str,
    text_x: f32,
    color: Color,
) {
    let text_w = rect.w - text_x - workspace::top_bar::TAB_TAIL;
    let text = Rect::new(rect.x + text_x, rect.y, text_w.max(0.0), TAB_H);
    // 路径的两端都有用；命令和进程名从头读，开头足以辨认。
    let label = if label.contains(['/', '\\']) {
        ellipsize(frame, label, app.fonts.ui, text.w)
    } else {
        truncate_end(frame, label, app.fonts.ui, text.w)
    };
    let clip = text.intersect(clip);
    ui_text(frame, app, text.x, text, &label, color, clip);
}

/// 终端结束时的说明和颜色：shell 退出了、伪终端断开了、或者辅助进程退出了；还能用时为 `None`。
fn end_note(app: &App) -> Option<(String, Color)> {
    let p = &*app.palette;
    if app.terminal.crashed {
        return Some((t!("terminal-helper-exited").to_string(), p.error));
    }
    let tab = app.terminal.tab()?;
    Some(match tab.ended? {
        TabEnd::Exited(_) if tab.run.is_some() && tab.stopped => {
            (t!("terminal-run-stopped").to_string(), p.text_dim)
        }
        TabEnd::Exited(0) if tab.run.is_some() => {
            (t!("terminal-run-finished").to_string(), p.text_dim)
        }
        TabEnd::Exited(code) => (t!("terminal-process-exited", code = code), p.text_dim),
        TabEnd::Disconnected => (t!("terminal-disconnected").to_string(), p.error),
    })
}

/// 终端结束后写在最后一行下面的一行：说明和「重新启动」按钮（↩ 也行）。
fn draw_end_notice(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let p = &*app.palette;
    let Some((note, color)) = end_note(app) else {
        return;
    };
    // 屏幕写满时写在最后一行上，遮住那一行。
    frame.surface_clipped(row, 0.0, p.editor_bg, clip);
    ui_text(frame, app, row.x, row, &note, color, clip);
    // 运行配置的标签再次运行的是配置，不是打开 shell。
    let label = match app.terminal.tab() {
        Some(tab) if tab.run.is_some() && !app.terminal.crashed => t!("terminal-run-again"),
        _ => t!("terminal-restart"),
    };
    let note_w = frame.measure(Font::ui(app.fonts.ui), &note);
    let label_w = frame.measure(Font::ui(app.fonts.ui), label);
    let button = Rect::new(
        row.x + note_w + 10.0,
        row.y,
        label_w + RESTART_ICON + 12.0,
        row.h,
    );
    let hovered = app.pointer.hover == Hover::TerminalHeader(HeaderHit::Restart);
    let fill = if hovered { p.hover } else { p.tab_fill };
    frame.rect_clipped(button, RADIUS_ROW, fill, clip);
    let icon = (
        button.x + 6.0 + icons::RETURN_KEY_WIDTH / 2.0,
        button.y + button.h / 2.0,
    );
    icons::return_key(frame, icon, p.text, clip);
    let text = button.x + 6.0 + RESTART_ICON;
    ui_text(frame, app, text, row, label, p.text, clip);
    app.hits.terminal.push((button, HeaderHit::Restart));
}

/// 在滚动条轨道上标出匹配的位置，当前匹配用强调色。匹配超过上限时等间隔取样。
fn draw_find_marks(
    frame: &mut Frame<'_>,
    app: &App,
    tab: &TermTab,
    find: &crate::app::terminal::TermFind,
    card: Rect,
    view: Rect,
) {
    /// 绘制的标记数量上限（个）：轨道高度的物理像素数远小于该值，超出的标记会落在相同像素上。
    const MAX_MARKS: usize = 2000;
    /// 标记的宽和高（逻辑像素）：宽度小于滚动条滑块，高度保证 1× 屏幕上至少 2 个物理像素。
    const MARK_SIZE: (f32, f32) = (4.0, 2.0);
    let p = &*app.palette;
    let lh = app.fonts.terminal_line_height;
    let content = (tab.display_len() as f32 * lh).max(view.h).max(1.0);
    let x = card.right() - 2.0 - MARK_SIZE.0;
    let mark = |frame: &mut Frame<'_>, at: usize, color: Color| {
        let display = tab.display_of(find.matches[at].0.line) as f32;
        let y = view.y + display * lh / content * view.h;
        let rect = Rect::new(x, y, MARK_SIZE.0, MARK_SIZE.1);
        frame.rect_clipped(rect, 0.0, color, view_clip(card, view));
    };
    let step = (find.matches.len() / MAX_MARKS).max(1);
    for at in (0..find.matches.len()).step_by(step) {
        mark(frame, at, p.search_current);
    }
    if let Some(current) = find.current.filter(|&i| i < find.matches.len()) {
        mark(frame, current, p.accent);
    }
}

/// 标记的裁剪范围：纵向为内容区，横向为面板，标记位于内容区右侧的留白内。
fn view_clip(card: Rect, view: Rect) -> Rect {
    Rect::new(card.x, view.y, card.w, view.h)
}

/// 查找条：浮在内容区右上角，与编辑区的查找条样式相同。
///
/// 从左到右是输入框、第几处和共几处、三个选项、上一处、下一处、关闭；没有匹配时上一处、下一处置灰。
fn draw_find(app: &mut App, frame: &mut Frame<'_>) {
    let p = &*app.palette;
    let Some(bar) = app.terminal_find_bar() else {
        return;
    };
    let Some(mut find) = app.terminal.find.take() else {
        return;
    };
    let focused = app.focus == Focus::TerminalFind
        && !app.terminal.borrowed()
        && !app.panes.drawing_background;
    // 只绘制细边框：查找条紧邻标签栏，阴影会投到标签栏上。
    let covered = frame.covered(bar, RADIUS_TAB);
    let edge = bar.inset(-1.0, -1.0);
    frame.rect_except(edge, RADIUS_TAB + 1.0, p.popup_border, covered);
    frame.rounded(bar, RADIUS_TAB, p.popup_bg);
    let inset = (bar.h - BUTTON_SMALL) / 2.0;
    let button = |i: f32| {
        let x = bar.right() - inset - BUTTON_SMALL - i * (BUTTON_SMALL + BUTTON_GAP);
        Rect::new(x, bar.y + inset, BUTTON_SMALL, BUTTON_SMALL)
    };
    let (close, next, previous) = (button(0.0), button(1.0), button(2.0));
    let hovered = |part| app.pointer.hover == Hover::TerminalHeader(HeaderHit::Find(part));
    let can_step = !find.matches.is_empty();
    let step = if can_step { p.text_muted } else { p.text_dim };
    for (rect, part) in [(previous, FindPart::Previous), (next, FindPart::Next)] {
        draw_button(frame, p, rect, bar, can_step && hovered(part), false);
    }
    draw_button(frame, p, close, bar, hovered(FindPart::Close), false);
    icons::chevron(
        frame,
        center(previous),
        8.0,
        icons::Direction::Up,
        step,
        bar,
    );
    icons::chevron(frame, center(next), 8.0, icons::Direction::Down, step, bar);
    icons::close(frame, center(close), 7.0, p.text_muted, bar);

    // 选项位于按钮左侧，查找条窄于 `FIND_OPTIONS_MIN` 时不显示。
    let option = |i: f32| {
        let x = previous.x - 6.0 - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        Rect::new(x, previous.y, TOGGLE_W, BUTTON_SMALL)
    };
    let options = [
        (option(0.0), find.options.case_sensitive, FindPart::Case),
        (option(1.0), find.options.whole_word, FindPart::Word),
        (option(2.0), find.options.regex, FindPart::Regex),
    ];
    let show_options = bar.w >= FIND_OPTIONS_MIN;
    if show_options {
        draw_search_options(
            app,
            frame,
            options.map(|(rect, on, part)| (rect, on, hovered(part))),
            bar,
        );
    }
    let count = match (
        find.field.text().is_empty(),
        find.matches.len(),
        find.current,
    ) {
        (true, ..) => String::new(),
        _ if find.invalid => t!("workspace-find-regex-invalid").into(),
        (false, 0, _) if !find.loaded => t!("terminal-find-searching").into(),
        (false, 0, _) => t!("terminal-find-no-results").into(),
        (false, n, Some(i)) => format!("{}/{n}", i + 1),
        (false, n, None) => format!("{n}"),
    };
    let failed = find.invalid || (!count.is_empty() && find.loaded && !can_step);
    let count_color = if failed { p.error } else { p.text_dim };
    // 计数靠选项（没有选项时是按钮）左边，输入框用剩下的宽度。
    let right = if show_options {
        options[0].0.x - 6.0
    } else {
        previous.x - 6.0
    };
    let count_x = right - frame.measure(Font::ui(app.fonts.ui_small), &count);
    ui_text_small(frame, app, count_x, bar, &count, count_color, bar);
    let text_right = if count.is_empty() {
        right
    } else {
        count_x - 10.0
    };
    let left = bar.x + 12.0;
    let field = Rect::new(left, bar.y, (text_right - left).max(0.0), bar.h);
    let caret = draw_bar_field(
        app,
        frame,
        field,
        &mut find.field,
        t!("terminal-find-placeholder"),
        focused,
    );
    if focused && caret.is_some() {
        app.ime.cursor = caret;
    }
    app.terminal.find = Some(find);
    // 排在命中列表最前：查找条覆盖下方内容，优先响应点击。
    let shown = options.into_iter().filter(|_| show_options);
    let hits = shown
        .map(|(rect, _, part)| (rect, HeaderHit::Find(part)))
        .chain([
            (previous, HeaderHit::Find(FindPart::Previous)),
            (next, HeaderHit::Find(FindPart::Next)),
            (close, HeaderHit::Find(FindPart::Close)),
            (bar, HeaderHit::Find(FindPart::Bar)),
        ]);
    let hits: Vec<_> = hits.collect();
    app.hits.terminal.splice(0..0, hits);
}
