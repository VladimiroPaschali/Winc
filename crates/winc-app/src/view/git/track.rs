//! 分支相对上游的领先、落后计数：落后（要拉取）写作 `↓N`，用 Git 修改的蓝色；领先（要推送）
//! 写作 `↑M`，用 Git 新增的绿色。日志的分支树、分支选择器、同步按钮、其他仓库和状态栏共用。

use cpui_render::{Color, Font, Frame, Rect};

use crate::app::App;
use crate::view::ui_text_small;
use winc_theme::Palette;

/// 计数的一侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    /// 落后上游：要拉取的提交。
    Behind,
    /// 领先上游：要推送的提交。
    Ahead,
}

/// 计数的一段：`↓N` 或 `↑M`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Count {
    pub text: String,
    pub side: Side,
}

/// 相对上游的计数：没有差异时为空，分叉时先落后后领先（`↓2 ↑3`）。
pub(crate) fn counts(ahead: u32, behind: u32) -> Vec<Count> {
    let behind = (behind > 0).then(|| Count {
        text: format!("↓{behind}"),
        side: Side::Behind,
    });
    let ahead = (ahead > 0).then(|| Count {
        text: format!("↑{ahead}"),
        side: Side::Ahead,
    });
    behind.into_iter().chain(ahead).collect()
}

/// 一侧计数的颜色。
pub(crate) fn ink(p: &Palette, side: Side) -> Color {
    match side {
        Side::Behind => p.git_modified,
        Side::Ahead => p.git_added,
    }
}

/// 各段连同段间空格的宽度（逻辑像素），按小号界面字号量；没有计数时为 0。
pub(crate) fn width(frame: &mut Frame<'_>, size: f32, counts: &[Count]) -> f32 {
    let font = Font::ui(size);
    let gaps = counts.len().saturating_sub(1) as f32 * frame.measure(font, " ");
    counts
        .iter()
        .map(|c| frame.measure(font, &c.text))
        .sum::<f32>()
        + gaps
}

/// 从 `x` 起在 `row` 中绘制计数，段间一个空格，每段的颜色取 `paint(侧)`；返回末尾的 x。
///
/// 一般传 [`ink`]；选中行的底色是强调色时改用行内的字色，计数仍看得清。
pub(crate) fn draw(
    frame: &mut Frame<'_>,
    app: &App,
    (mut x, row): (f32, Rect),
    counts: &[Count],
    clip: Rect,
    paint: impl Fn(Side) -> Color,
) -> f32 {
    let space = frame.measure(Font::ui(app.fonts.ui_small), " ");
    for (i, count) in counts.iter().enumerate() {
        if i > 0 {
            x += space;
        }
        x = ui_text_small(frame, app, x, row, &count.text, paint(count.side), clip);
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_list_behind_before_ahead_and_skip_zeros() {
        let texts = |ahead, behind| -> Vec<(String, Side)> {
            counts(ahead, behind)
                .into_iter()
                .map(|c| (c.text, c.side))
                .collect()
        };
        assert!(texts(0, 0).is_empty());
        assert_eq!(texts(3, 0), [("↑3".to_owned(), Side::Ahead)]);
        assert_eq!(
            texts(1, 4),
            [
                ("↓4".to_owned(), Side::Behind),
                ("↑1".to_owned(), Side::Ahead)
            ]
        );
    }
}
