//! 输入法组字、提交及候选窗的定位。

use std::time::Duration;

use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::Ime;

use super::*;

/// 空组字事件先于提交到达时的短暂保留窗口；超时或后续非输入法事件到来后即视为组字已取消。
const EMPTY_PREEDIT_GRACE: Duration = Duration::from_millis(100);

/// 空组字事件可能先于提交到达，保留接收位置直至提交或下一次组字。
#[derive(Clone, PartialEq, Eq)]
enum Recipient {
    Editor(Option<winc_editor::DocumentId>),
    Diff(winc_editor::DocumentId, Option<std::path::PathBuf>),
    Combined(winc_editor::DocumentId, Option<u32>),
    PluginInput(Option<u64>, Option<usize>),
    Page(Option<winc_editor::DocumentId>, Option<u64>),
    Terminal(Option<u16>),
    Dialog(Option<winc_layout::DialogPart>),
    Setting(Option<winc_layout::Setting>),
    Other(Focus),
}

impl App {
    /// 组字文字已清空时，若后续按键或点击仍发生在原组字位置，说明先前的空 `Preedit` 为取消，
    /// 立即结束本次会话；若已切到其他位置，则保留 `empty_since` 让宽限期自然过期，既拦截原位置
    /// 迟到的 `Commit`，又避免宽限期过后永久丢弃新位置的直接上屏 `Commit`（如 X11）。
    pub(in crate::app) fn clear_ime_empty_wait(&mut self) {
        if !self.ime.preedit.is_empty() || !self.ime.field_preedit.is_empty() {
            return;
        }
        if self.ime.recipient.as_ref() == Some(&self.ime_recipient()) {
            self.ime.reset_session();
        }
    }

    fn ime_recipient(&self) -> Recipient {
        match self.focus {
            Focus::Editor if self.combined_active() => {
                let Some(tab) = self.combined_tab() else {
                    return Recipient::Editor(None);
                };
                let section = tab.current.and_then(|i| tab.sections.get(i));
                Recipient::Combined(tab.doc, section.map(|section| section.id))
            }
            Focus::Editor => match self.editor.active() {
                Some(doc) => match doc.diff.as_deref() {
                    Some(view) => {
                        let side = view
                            .editing
                            .or_else(|| view.read_caret().map(|(side, _)| side))
                            .unwrap_or(winc_editor::diff_view::RIGHT);
                        Recipient::Diff(
                            doc.id,
                            view.editable_path(side).map(std::path::Path::to_owned),
                        )
                    }
                    None => Recipient::Editor(Some(doc.id)),
                },
                None => Recipient::Editor(None),
            },
            Focus::PluginInput => match self.overlays.plugin_input.as_ref() {
                Some(dialog) => {
                    let field = match dialog.focus {
                        winc_layout::PluginInputPart::Field(index) => Some(index),
                        _ => None,
                    };
                    Recipient::PluginInput(Some(dialog.instance), field)
                }
                None => Recipient::PluginInput(None, None),
            },
            Focus::PageField => match self.current_page_field_identity() {
                Some((doc, revision)) => Recipient::Page(Some(doc), Some(revision)),
                None => Recipient::Page(self.keyboard_page(), None),
            },
            Focus::Terminal => Recipient::Terminal(self.terminal.tab().map(|tab| tab.id)),
            Focus::Dialog => Recipient::Dialog(
                self.overlays
                    .form_dialog
                    .as_ref()
                    .map(|dialog| dialog.focus),
            ),
            Focus::Setting => {
                Recipient::Setting(self.settings.editing.as_ref().map(|(setting, _)| *setting))
            }
            focus => Recipient::Other(focus),
        }
    }

    /// 输入目标切换时清空画面上的组字缓冲并请求重绘，实际的系统输入法重置由下一帧统一完成。
    pub(in crate::app) fn sync_ime_focus_change(&mut self) {
        let current = self.ime_recipient();
        if self.ime.recipient.as_ref().is_some_and(|r| *r != current)
            || self
                .ime
                .last_recipient
                .as_ref()
                .is_some_and(|r| *r != current)
        {
            if self.ime.recipient.as_ref().is_some_and(|r| *r != current) {
                self.ime.empty_since.get_or_insert_with(Instant::now);
            }
            if !self.ime.preedit.is_empty() || !self.ime.field_preedit.is_empty() {
                self.request_redraw();
            }
            self.ime.clear_preedit();
        }
    }

    /// 处理输入法事件 `ime`。
    ///
    /// 组字文字和光标暂存用于显示，提交时核对接收位置。
    pub(in crate::app) fn on_ime(&mut self, ime: Ime) {
        // 输入法每次启用时清除此前告知的候选窗位置（Wayland 上窗口获得键盘焦点即重新启用），
        // 下一帧重新告知。
        if matches!(ime, Ime::Enabled) {
            self.ime.last_area = None;
        }
        if matches!(ime, Ime::Disabled) {
            self.ime.reset_session();
        }
        // 窗口内的提示框或图标选择弹窗拦截按键时，输入法的文字同样不交给它下面的编辑区和输入框。
        if self.overlays.alert.is_some() || self.overlays.project_icon_dialog.is_some() {
            return;
        }
        if self.focus == Focus::Editor
            && self.preview_has_focus()
            && matches!(ime, Ime::Preedit(..) | Ime::Commit(_))
        {
            return;
        }
        if self.ime.preedit.is_empty()
            && self.ime.field_preedit.is_empty()
            && self
                .ime
                .empty_since
                .is_some_and(|at| at.elapsed() >= EMPTY_PREEDIT_GRACE)
        {
            self.ime.recipient = None;
            self.ime.empty_since = None;
        }
        match &ime {
            Ime::Preedit(text, _) if !text.is_empty() => {
                self.ime.recipient = Some(self.ime_recipient());
                self.ime.empty_since = None;
            }
            Ime::Preedit(text, _) if text.is_empty() => {
                if self.ime.recipient.is_some() {
                    self.ime.empty_since = Some(Instant::now());
                }
                if self
                    .ime
                    .recipient
                    .as_ref()
                    .is_some_and(|owner| *owner != self.ime_recipient())
                {
                    self.ime.clear_preedit();
                    self.request_redraw();
                    return;
                }
            }
            Ime::Commit(_) => {
                self.ime.empty_since = None;
                if let Some(owner) = self.ime.recipient.take()
                    && owner != self.ime_recipient()
                {
                    self.ime.clear_preedit();
                    self.request_redraw();
                    return;
                }
            }
            _ => {}
        }
        if matches!(ime, Ime::Preedit(..) | Ime::Commit(_)) {
            if self.plugins.is_some() {
                self.keyboard_page_interaction();
            }
            self.dismiss_hover_card();
            self.dismiss_lsp_hover();
        }
        match ime {
            // 组字文字只属于焦点所在的一处，另一处的清空。
            Ime::Preedit(text, cursor) => {
                self.ime.preedit_cursor = cursor.map(|(_, end)| end);
                if self.focus.is_field() {
                    self.ime.field_preedit = text;
                    self.ime.preedit.clear();
                } else {
                    // 尚未在预览上点击就开始组字时，预览同样显示光标和组字文字。
                    if !text.is_empty() && self.focus == Focus::Editor && self.markdown_live() {
                        self.start_live_editing();
                    }
                    let starting = self.ime.preedit.is_empty() && !text.is_empty();
                    self.ime.preedit = text;
                    self.ime.field_preedit.clear();
                    // 全选后光标可能在文末，首帧就要让组字起点和候选窗可见。
                    if starting
                        && let Some(doc) = self.editor.active()
                        && let Some(sel) = self.preedit_selection(doc)
                    {
                        self.scroll.glide = None;
                        self.reveal_position(Some(sel.from()));
                    }
                }
            }
            Ime::Commit(text) => {
                self.ime.clear_preedit();
                self.commit_text(text);
            }
            Ime::Disabled => self.ime.clear_preedit(),
            Ime::Enabled => {}
        }

        self.request_redraw();
    }

    /// 原生字符检视器输入不属于任何组字，不能消费迟到提交的接收者。
    #[cfg(target_os = "macos")]
    pub(in crate::app) fn insert_native_text(&mut self, text: String) {
        if self.overlays.alert.is_some()
            || self.overlays.project_icon_dialog.is_some()
            || (self.focus == Focus::Editor && self.preview_has_focus())
            || !self.takes_text()
        {
            return;
        }
        if self.plugins.is_some() {
            self.keyboard_page_interaction();
        }
        self.dismiss_hover_card();
        self.dismiss_lsp_hover();
        self.commit_text(text);
        self.request_redraw();
    }

    fn commit_text(&mut self, text: String) {
        self.scroll.keyed = true;
        if !self.settings.open && !self.overlays.has_dialog() && self.table_filter_commit(&text) {
            return;
        }
        let focus = self.focus;
        if focus == Focus::Editor {
            self.vim_record(text.chars().map(winc_vim::Key::char));
        }
        match focus {
            focus if focus.is_field() => self.insert_field_text(&text),
            Focus::Editor if self.diff_edit_text(&text) => {}
            Focus::Editor => self.insert_typed_text(text),
            Focus::Terminal => self.terminal_commit(&text),
            _ => {}
        }
    }

    fn ime_awaiting_commit(&self) -> bool {
        !self.ime.preedit.is_empty()
            || !self.ime.field_preedit.is_empty()
            || self
                .ime
                .empty_since
                .is_some_and(|at| at.elapsed() < EMPTY_PREEDIT_GRACE)
    }

    /// 空组字事件可能先于提交到达；标签在此期间也不能被换成文件页面。
    pub(in crate::app) fn awaiting_text_commit(&self, doc: winc_editor::DocumentId) -> bool {
        self.ime_awaiting_commit() && self.ime.recipient == Some(Recipient::Editor(Some(doc)))
    }

    pub(in crate::app) fn awaiting_page_commit(&self) -> Option<winc_editor::DocumentId> {
        if !self.ime_awaiting_commit() {
            return None;
        }
        let Some(Recipient::Page(Some(doc), Some(revision))) = self.ime.recipient else {
            return None;
        };
        self.current_page_field_identity()
            .and_then(|(current, rev)| (current == doc && rev == revision).then_some(current))
    }

    /// 普通文本区中由组字暂时覆盖的选区，绘制和滚动共用同一起点。
    pub(crate) fn preedit_selection(&self, doc: &winc_editor::Document) -> Option<Selection> {
        (!self.preedit_at(Focus::Editor).is_empty()
            && !doc.selection.is_empty()
            && doc.shows_text()
            && doc.readonly_reason().is_none()
            && doc
                .current_columns(doc.tab_width(self.editor.tab_width))
                .is_none())
        .then_some(doc.selection)
    }

    /// 返回输入法在组字文字 `text` 中的光标（字节偏移）。输入法要求隐藏光标，或位置不在 `text`
    /// 的字符边界上时为 `None`。
    pub(crate) fn preedit_cursor(&self, text: &str) -> Option<usize> {
        self.ime
            .preedit_cursor
            .filter(|&at| text.is_char_boundary(at))
    }

    /// 输入法正在组字的文字，只在焦点位于 `focus` 时返回。
    ///
    /// 组字文字显示在焦点所在的一处：编辑区、可编辑的预览和终端都读取同一份文字，各自只在
    /// 持有焦点时显示。
    pub(crate) fn preedit_at(&self, focus: Focus) -> &str {
        if self.focus == focus {
            &self.ime.preedit
        } else {
            ""
        }
    }

    /// 焦点所在的位置是否可以输入文字：输入框、未结束的终端，或者可以编辑文字的文档（含光标
    /// 位于差异中）。输入法只在这些位置生效。
    ///
    /// Vim 模式下只有插入模式可以输入文字：其余模式停用输入法，按键以字符送达。查找对话框处于
    /// 普通模式时同样如此。
    pub(in crate::app) fn takes_text(&self) -> bool {
        // 提示框或图标选择弹窗接管按键，底下的输入位置保留到关闭后再恢复。
        if self.overlays.alert.is_some() || self.overlays.project_icon_dialog.is_some() {
            return false;
        }
        if !self.settings.open && !self.overlays.has_dialog() && self.table_filter_open() {
            return true;
        }
        match self.focus {
            Focus::PluginInput => self.overlays.plugin_input.as_ref().is_some_and(|dialog| {
                let winc_layout::PluginInputPart::Field(index) = dialog.focus else {
                    return false;
                };
                dialog
                    .fields
                    .get(index)
                    .is_some_and(|field| !field.disabled && !field.hidden && field.is_text_input())
            }),
            Focus::SearchDialog | Focus::SearchMask | Focus::SearchExclude
                if self.search_dialog_normal() =>
            {
                false
            }
            Focus::Terminal => self.terminal.tab().is_some_and(|t| t.ended.is_none()),
            Focus::Editor
                if self
                    .vim_mode()
                    .is_some_and(|mode| mode != winc_vim::Mode::Insert) =>
            {
                false
            }
            Focus::Editor if self.preview_has_focus() => false,
            Focus::Editor => self.editor.active().is_some_and(|doc| {
                let diff = doc.diff.as_deref();
                doc.edits_text()
                    || diff.is_some_and(|v| v.editing.is_some() || v.read_caret().is_some())
            }),
            focus => focus.is_field(),
        }
    }

    /// 只向当前窗口的输入法提供正文；输入框、预览和模态提示框均不公开底下的文字。
    #[cfg(target_os = "macos")]
    pub(in crate::app) fn update_input_context(&self) {
        let Some(context) = &self.ime.context else {
            return;
        };
        let editor = if self.window.focused
            && !self.window.hidden
            && self.focus == Focus::Editor
            && !self.settings.open
            && !self.overlays.has_dialog()
            && self.input.pending_chord.is_none()
            && self.takes_text()
            && !self.markdown_focused()
            && !self.table_filter_open()
        {
            self.editor
                .active()
                .filter(|doc| doc.edits_text() && doc.text_editable())
                .and_then(|doc| Some((doc.text().rope()?, doc.selection)))
        } else {
            None
        };
        context.update(editor);
    }

    /// 让输入法的状态与焦点一致，并把候选窗的位置（`ImeState::cursor`，逻辑像素）同步给窗口。
    ///
    /// 焦点不在可以输入文字的位置时停用输入法：按键按原样送达，不进入组字，候选窗也不会出现在
    /// 上一次输入的位置。位置没有变化时不重复设置。窗口按系统的逻辑坐标接收位置，界面的逻辑
    /// 像素乘以界面缩放倍数后传入。
    pub(in crate::app) fn update_ime_area(&mut self) {
        // 等待两段组合键的第二段时同样停用：第二段的字母键不进入组字。
        let allowed = self.takes_text() && self.input.pending_chord.is_none();
        let current = self.ime_recipient();
        let switched = self.ime.last_recipient.as_ref() != Some(&current);
        self.ime.last_recipient = Some(current.clone());
        if switched {
            if self.ime.recipient.as_ref().is_some_and(|r| *r != current) {
                self.ime.empty_since.get_or_insert_with(Instant::now);
            }
            if !self.ime.preedit.is_empty() || !self.ime.field_preedit.is_empty() {
                self.request_redraw();
            }
            self.ime.clear_preedit();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        let xim_handled = if let Some(window) = &self.window.handle {
            let zoom = self.zoom();
            let area = allowed.then_some(self.ime.cursor).flatten().map(|area| {
                cpui_render::Rect::new(area.x * zoom, area.y * zoom, area.w * zoom, area.h * zoom)
            });
            crate::x11::xim::sync(window, allowed, area, switched)
        } else {
            false
        };
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let xim_handled = false;

        if !allowed {
            if !self.ime.preedit.is_empty() || !self.ime.field_preedit.is_empty() {
                self.request_redraw();
            }
            self.ime.clear_preedit();
        }
        if xim_handled {
            // 保持 winit 侧缓存为空：若 XIM 连接中途断开并回退到 winit，下一帧会重新启用并定位。
            self.ime.allowed = None;
            self.ime.last_area = None;
            return;
        }

        let reset_active = allowed
            && switched
            && self.ime.allowed == Some(true)
            && self.ime.recipient.as_ref().is_some_and(|r| *r != current);
        if reset_active && let Some(window) = &self.window.handle {
            window.set_ime_allowed(false);
            window.set_ime_allowed(true);
            #[cfg(windows)]
            crate::windows::reactivate_ime_context(window);
            self.ime.last_area = None;
        } else if self.ime.allowed != Some(allowed)
            && let Some(window) = &self.window.handle
        {
            window.set_ime_allowed(allowed);
            #[cfg(windows)]
            if allowed {
                crate::windows::reactivate_ime_context(window);
            }
            self.ime.allowed = Some(allowed);
            // 重新启用后再告知一次候选窗的位置。
            self.ime.last_area = None;
        }
        if !allowed {
            return;
        }
        if let (Some(area), Some(window)) = (self.ime.cursor, &self.window.handle)
            && self.ime.last_area != Some(area)
        {
            self.ime.last_area = Some(area);
            let zoom = f64::from(self.zoom());
            let position = LogicalPosition::new(f64::from(area.x) * zoom, f64::from(area.y) * zoom);
            window.set_ime_cursor_area(
                position,
                LogicalSize::new(f64::from(area.w) * zoom, f64::from(area.h) * zoom),
            );
            #[cfg(windows)]
            crate::windows::set_ime_composition_position(window, position);
        }
    }

    /// 收取 X11 XIM 产生的输入法事件（组字、提交与未被输入法消费的按键）并分发。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(in crate::app) fn poll_xim(&mut self) {
        let Some(window) = self.window.handle.clone() else {
            return;
        };
        for event in crate::x11::xim::take_events(&window) {
            match event {
                crate::x11::xim::XimEvent::Ime(ime) => self.on_ime(ime),
                crate::x11::xim::XimEvent::Key(key) => self.on_key(&key),
            }
        }
    }

    /// 轮询 X11 XIM 连接以接收输入法回包（未消费按键、组字、鼠标点击候选词提交）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(in crate::app) fn xim_tick(&mut self, now: Instant) -> Option<Instant> {
        if crate::x11::xim::poll() {
            self.poll_xim();
        }
        crate::x11::xim::poll_interval().map(|delay| now + delay)
    }
}

/// 输入法的状态：正在组字的文字，以及候选框的定位。
#[derive(Default)]
pub struct ImeState {
    recipient: Option<Recipient>,
    /// 收到空 `Preedit` 清空组字文字的时刻，用于区分紧随其后的提交与用户取消组字。
    empty_since: Option<Instant>,
    /// 上一次同步输入法时的接收目标，用于在同一 `Focus` 内切换输入框时重置组字。
    last_recipient: Option<Recipient>,
    /// 供当前窗口的输入法查询的文档快照。
    #[cfg(target_os = "macos")]
    pub(in crate::app) context: Option<std::rc::Rc<crate::macos::InputContext>>,
    /// 编辑区中输入法正在组字的文字。
    pub preedit: String,
    /// 输入框中输入法正在组字的文字。
    pub field_preedit: String,
    /// 输入法在组字文字中的光标（字节偏移）。报告的是一段范围时取其终点，要求隐藏光标时
    /// 为 `None`。
    pub(crate) preedit_cursor: Option<usize>,
    /// 输入法候选框应出现的位置。
    pub(crate) cursor: Option<cpui_render::Rect>,
    /// 上一次告知窗口的候选区域。
    pub(in crate::app) last_area: Option<cpui_render::Rect>,
    /// 上一次告知窗口的输入法是否启用，尚未告知时为 `None`。
    pub(in crate::app) allowed: Option<bool>,
}

impl ImeState {
    fn clear_preedit(&mut self) {
        self.preedit.clear();
        self.field_preedit.clear();
        self.preedit_cursor = None;
    }

    fn reset_session(&mut self) {
        self.recipient = None;
        self.empty_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_empty_wait_resets_same_recipient_and_lets_cross_recipient_expire() {
        let mut app = App::for_test(
            winc_editor::Editor::default(),
            winc_config::Config::default(),
        );
        app.set_focus(Focus::Search);
        app.on_ime(Ime::Preedit("a".into(), None));
        app.on_ime(Ime::Preedit(String::new(), None));
        app.clear_ime_empty_wait();
        assert!(app.ime.recipient.is_none());
        assert!(app.ime.empty_since.is_none());

        let doc = winc_editor::Document::from_text(winc_editor::DocumentId(1), "");
        app.editor.insert_document(doc);
        app.set_focus(Focus::Editor);
        app.on_ime(Ime::Commit("x".into()));
        assert_eq!(
            app.editor
                .active()
                .unwrap()
                .text()
                .rope()
                .unwrap()
                .to_string(),
            "x"
        );

        app.set_focus(Focus::Search);
        app.on_ime(Ime::Preedit("b".into(), None));
        app.on_ime(Ime::Preedit(String::new(), None));
        app.set_focus(Focus::Editor);
        app.clear_ime_empty_wait();
        assert!(app.ime.recipient.is_some());
        assert!(app.ime.empty_since.is_some());

        app.ime.empty_since = Some(Instant::now() - EMPTY_PREEDIT_GRACE);
        app.on_ime(Ime::Commit("y".into()));
        assert_eq!(
            app.editor
                .active()
                .unwrap()
                .text()
                .rope()
                .unwrap()
                .to_string(),
            "xy"
        );
    }

    #[test]
    fn mid_preedit_focus_switch_expires_after_grace_period() {
        let mut app = App::for_test(
            winc_editor::Editor::default(),
            winc_config::Config::default(),
        );
        let doc = winc_editor::Document::from_text(winc_editor::DocumentId(1), "");
        app.editor.insert_document(doc);

        app.set_focus(Focus::Search);
        app.on_ime(Ime::Preedit("旧".into(), None));
        app.set_focus(Focus::Editor);
        app.sync_ime_focus_change();
        assert!(app.ime.recipient.is_some());
        assert!(app.ime.empty_since.is_some());

        // 宽限期内迟到的 Commit 被拦截。
        app.on_ime(Ime::Commit("旧".into()));
        assert_eq!(
            app.editor
                .active()
                .unwrap()
                .text()
                .rope()
                .unwrap()
                .to_string(),
            ""
        );

        // 再次触发中途中切换并过期后，新焦点的直接 Commit 正常上屏。
        app.set_focus(Focus::Search);
        app.on_ime(Ime::Preedit("旧".into(), None));
        app.set_focus(Focus::Editor);
        app.sync_ime_focus_change();
        app.ime.empty_since = Some(Instant::now() - EMPTY_PREEDIT_GRACE);
        app.on_ime(Ime::Commit("。".into()));
        assert_eq!(
            app.editor
                .active()
                .unwrap()
                .text()
                .rope()
                .unwrap()
                .to_string(),
            "。"
        );
    }
}
