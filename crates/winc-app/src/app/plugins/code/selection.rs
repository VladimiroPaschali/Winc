//! 光标、选区与可见行变化的通知 `winc/selectionChanged`，插件用 `winc/watchSelection` 开启。
//!
//! 只有开启了通知的进程才参与比较，没有这样的进程时每轮只多一次遍历。

use std::ops::Range;

use winc_editor::DocumentId;

use super::editor::{selection_fields, text_document};
use super::messages::{self, Inbound, Reason};
use super::*;

/// 两次 `winc/selectionChanged` 之间的最短间隔（50 毫秒）。
pub(super) const GAP: Duration = Duration::from_millis(50);
/// 一条通知最多列出的选区数，主选区总在其中。
pub(super) const MAX_SELECTIONS: usize = 1000;

/// 最近告知进程的光标状态。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Caret {
    document: DocumentId,
    revision: u64,
    /// 主选区在前，至多 [`MAX_SELECTIONS`] 个。
    selections: Vec<Selection>,
    /// 文本区中可见的行，从 0 起。
    visible: Range<usize>,
}

/// 一个进程的 `winc/selectionChanged` 通知。
#[derive(Debug, Default)]
pub(super) struct Watch {
    /// 最近告知的状态，尚未告知过时为 `None`，内层的 `None` 表示没有文本文档。
    sent: Option<Option<Caret>>,
    /// 最近一次发出的时刻。
    at: Option<Instant>,
}

/// 读取 `winc/watchSelection` 的参数。
pub(super) fn watch_selection(params: &Json) -> Result<Inbound, Reason> {
    match params.get("enabled") {
        Some(Json::Bool(enabled)) => Ok(Inbound::WatchSelection(*enabled)),
        _ => Err(Reason::BadParams {
            method: "winc/watchSelection",
            field: "enabled",
        }),
    }
}

impl App {
    /// 开启或关闭插件 `plugin` 的 `winc/selectionChanged`。重复开启时再告知一次当前的状态。
    pub(super) fn code_watch_selection(&mut self, plugin: &str, enabled: bool) {
        if let Some(process) = (self.plugins.as_mut()).and_then(|p| p.code.running.get_mut(plugin))
        {
            process.selection = enabled.then(Watch::default);
        }
    }

    /// 当前文本文档的光标状态，当前标签不是文本文档时为 `None`。
    fn caret(&self) -> Option<Caret> {
        let doc = self.editor.active().filter(|doc| text_document(doc))?;
        let top = doc.scroll_line.max(0.0) as usize;
        let start = doc.line_of_row(top);
        let end = doc.line_of_row(top + self.visible_lines()).max(start) + 1;
        Some(Caret {
            document: doc.id,
            revision: doc.revision,
            selections: std::iter::once(doc.selection)
                .chain(doc.extra_selections().iter().copied())
                .take(MAX_SELECTIONS)
                .collect(),
            visible: start..end,
        })
    }

    /// 光标、选区或可见的行变化时向开启了通知的进程发出 `winc/selectionChanged`，同一进程两次
    /// 之间至少相隔 [`GAP`]。返回下一次需要检查的时刻。
    pub(super) fn code_selection_tick(&mut self, now: Instant) -> Option<Instant> {
        let watched = |process: &Process| process.selection.is_some() && process.running();
        if !(self.plugins.as_ref()?.code.running.values()).any(watched) {
            return None;
        }
        let caret = self.caret();
        let content = caret
            .as_ref()
            .and_then(|caret| self.editor.document(caret.document))
            .map(winc_editor::Document::text);
        // 没有权限读取当前文档的插件得到与没有文本文档时相同的通知。
        let unreadable: Vec<String> = caret.as_ref().map_or_else(Vec::new, |caret| {
            (self.plugins.iter())
                .flat_map(|plugins| &plugins.code.running)
                .filter(|(_, process)| watched(process))
                .filter(|(name, _)| !self.code_format_reaches(name, caret.document))
                .map(|(name, _)| name.clone())
                .collect()
        });
        let mut wake: Option<Instant> = None;
        let mut bodies = [None, None];
        for (name, process) in &mut self.plugins.as_mut()?.code.running {
            if !process.running() {
                continue;
            }
            let Some(watch) = &mut process.selection else {
                continue;
            };
            let caret = caret.as_ref().filter(|_| !unreadable.contains(name));
            if watch.sent.as_ref().map(Option::as_ref) == Some(caret) {
                continue;
            }
            if let Some(next) = watch.at.map(|at| at + GAP).filter(|&next| now < next) {
                wake = Some(wake.map_or(next, |soon| soon.min(next)));
                continue;
            }
            *watch = Watch {
                sent: Some(caret.cloned()),
                at: Some(now),
            };
            let body = bodies[usize::from(caret.is_some())].get_or_insert_with(|| {
                let params = match caret.zip(content) {
                    None => vec![("document", Json::Null)],
                    Some((caret, content)) => {
                        let selections = caret.selections.iter().copied();
                        let line = |line: usize| Json::Number(line as f64);
                        let visible = Json::object([
                            ("start", line(caret.visible.start + 1)),
                            ("end", line(caret.visible.end)),
                        ]);
                        vec![
                            ("document", Json::Number(caret.document.0 as f64)),
                            ("revision", Json::Number(caret.revision as f64)),
                            ("selections", selection_fields(content, selections)),
                            ("visibleLines", visible),
                        ]
                    }
                };
                messages::notification("winc/selectionChanged", Json::object(params))
            });
            process.send(body.clone(), now);
        }
        wake
    }
}
