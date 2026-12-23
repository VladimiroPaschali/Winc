//! 页面的定位权限只属于最近操作的页面。焦点和滚动通知不授予其他操作权限。

use super::super::pages::{NodeKind, PageAction, Reveal, controls::HIGH};
use super::editor::Failure;
use super::*;
use crate::plugin_page::PageBars;

impl App {
    /// 只记录实际输入，程序改变焦点和惯性滚动不更新操作目标。
    pub(in crate::app) fn page_interaction(&mut self, doc: Option<DocumentId>) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        let pages = &mut plugins.pages;
        let next = doc.and_then(|doc| {
            let page = pages.get(doc)?;
            let pane = (!page.docked()).then_some(self.editor.panes.focused);
            Some((doc, pane))
        });
        if pages.interaction.map(|(id, pane, _)| (id, pane)) != next {
            if let Some((id, ..)) = pages.interaction
                && let Some(page) = pages.get_mut(id)
            {
                page.view.reveal = None;
            }
            pages.interaction = next.map(|(doc, pane)| (doc, pane, Instant::now()));
        }
    }

    /// 只把未被浮层拦截的按键归给页面。
    pub(in crate::app) fn keyboard_page_interaction(&mut self) {
        if self
            .plugins
            .as_ref()
            .is_none_or(|p| p.pages.iter().next().is_none())
        {
            return;
        }
        let current = self.page_with_keyboard();
        self.page_interaction(current);
        if !self.ime.field_preedit.is_empty()
            && let Some(page) = current.and_then(|doc| self.plugin_page_mut(doc))
            && matches!(page.view.reveal, Some(Reveal::Field(..)))
        {
            page.view.reveal = None;
        }
    }

    fn page_with_keyboard(&self) -> Option<DocumentId> {
        if !matches!(
            self.focus,
            Focus::PageField | Focus::Editor | Focus::SidebarPage | Focus::PanelPage
        ) || self.page_covered()
        {
            return None;
        }
        self.keyboard_page()
    }

    /// 关闭或停止页面时撤销定位权限。
    pub(in crate::app::plugins) fn clear_page_target(&mut self, doc: DocumentId) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        if plugins.pages.interaction.is_some_and(|(id, ..)| id == doc) {
            plugins.pages.interaction = None;
        }
        if plugins
            .pages
            .reported
            .as_ref()
            .is_some_and(|(id, _)| *id == doc)
        {
            plugins.pages.reported = None;
            #[cfg(target_os = "macos")]
            if let Some(window) = &self.window.handle {
                crate::macos::publish_page_button(window, None);
            }
            self.page_notice(doc, "winc/focused", ("id", Json::Null));
        }
    }

    /// 页面被遮挡时不接受定位请求。
    fn page_covered(&self) -> bool {
        self.settings.open
            || self.modal_open()
            || self.overlays.has_dialog()
            || self.overlays.picker.open
            || (self.window.handle.is_some() && !self.window.focused)
    }

    /// 核对接收时刻、进程、标签和实际显示的子树，避免排队中的请求移动其他页面的光标。
    pub(super) fn navigate_page(
        &mut self,
        plugin: &str,
        name: &str,
        tab: Option<u64>,
        id: String,
        end: Option<bool>,
        received: Instant,
    ) -> Result<(), Failure> {
        let (doc, pane, since) = self
            .plugins
            .as_ref()
            .and_then(|p| p.pages.interaction)
            .ok_or(Failure::PageDenied)?;
        let page = self.plugin_page(doc).ok_or(Failure::PageDenied)?;
        if since > received
            || page.plugin != plugin
            || page.page != name
            || tab.is_some_and(|tab| tab != doc.0)
            || page.detached()
            || self.page_covered()
        {
            return Err(Failure::PageDenied);
        }
        let PageState::Ready(tree) = &page.state else {
            return Err(Failure::PageDenied);
        };
        if !tree.contains(&id) {
            return Err(Failure::Params(messages::Reason::BadParams {
                method: if end.is_some() {
                    "winc/focus"
                } else {
                    "winc/reveal"
                },
                field: "id",
            }));
        }
        if !self.ime.preedit.is_empty() || !self.ime.field_preedit.is_empty() {
            return Err(Failure::Composing);
        }
        if self.page_with_keyboard() != Some(doc)
            || pane.is_some_and(|pane| pane != self.editor.panes.focused)
            || page.sidebar && (!self.sidebar_open() || self.shown_sidebar_page() != Some(doc))
            || page.panel && self.shown_panel_page() != Some(doc)
            || tree.visible(&id, &page.view).is_none()
        {
            return Err(Failure::PageDenied);
        }
        if let Some(end) = end {
            let action = page.action_of(&id).ok_or(Failure::PageDenied)?;
            if action == PageAction::Field {
                self.request_page_field_focus(doc, id, Some(end));
                return Ok(());
            } else {
                self.leave_page_field(doc);
                self.set_focus(self.page_home_focus(doc));
                let page = self.plugin_page_mut(doc).ok_or(Failure::PageDenied)?;
                page.view.selection = None;
                page.focus = Some(id.clone());
            }
            self.report_page_focus();
        }
        self.plugin_page_mut(doc)
            .ok_or(Failure::PageDenied)?
            .view
            .reveal = Some(Reveal::Node(id));
        self.request_redraw();
        Ok(())
    }

    /// 已在前台绘出的输入框可以立即接收键盘，其余输入框等待定位。
    pub(in crate::app::plugins) fn request_page_field_focus(
        &mut self,
        doc: DocumentId,
        id: String,
        end: Option<bool>,
    ) {
        let stamp = self.page_hit_stamp(doc);
        let visible = self
            .preview
            .pages
            .current(doc)
            .and_then(|layout| layout.wraps.get(&id))
            .is_some_and(|paint| !paint.wrapping())
            && self.hits.plugin_page.iter().any(|(rect, hit)| {
                hit.doc == doc
                    && hit.stamp == stamp
                    && *hit.id == id
                    && matches!(
                        hit.kind,
                        crate::app::plugins::page_input::HitKind::Field(None)
                    )
                    && rect.h > 0.0
                    && rect.w > 0.0
            });
        let Some(page) = self.plugin_page_mut(doc) else {
            return;
        };
        page.view.reveal = Some(Reveal::Field(id, end));
        if visible {
            self.apply_page_focus(doc);
        }
        self.request_redraw();
    }

    /// 排出目标后再次核对键盘归属和组字状态，避免等待期间转移输入。
    pub(crate) fn apply_page_focus(&mut self, doc: DocumentId) {
        let Some(page) = self.plugin_page_mut(doc) else {
            return;
        };
        let Some(Reveal::Field(id, end)) = page.view.reveal.take() else {
            return;
        };
        if self.page_with_keyboard() != Some(doc)
            || !self
                .plugins
                .as_ref()
                .and_then(|p| p.pages.interaction)
                .is_some_and(|(id, pane, _)| {
                    id == doc && pane.is_none_or(|p| p == self.editor.panes.focused)
                })
            || !self.ime.preedit.is_empty()
            || !self.ime.field_preedit.is_empty()
            || !self.plugin_page(doc).is_some_and(|page| {
                (end.is_none() || !page.detached())
                    && page.action_of(&id) == Some(PageAction::Field)
            })
        {
            return;
        }
        self.focus_page_field(doc, id.clone());
        if let Some(end) = end
            && let Some(input) = self.focused_page_field()
        {
            input.field.move_to_edge(end, false);
        }
        if let Some(page) = self.plugin_page_mut(doc) {
            page.view.reveal = Some(Reveal::Node(id));
        }
        self.report_page_focus();
    }

    fn page_notice(&mut self, doc: DocumentId, method: &str, field: (&str, Json)) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        let Some(page) = plugins
            .pages
            .get(doc)
            .filter(|p| !p.detached() && matches!(p.state, PageState::Ready(_)))
        else {
            return;
        };
        let (plugin, name) = (page.plugin.clone(), page.page.clone());
        if method == "winc/focused" && plugins.pages.pending {
            for event in plugins.pages.field_events(doc) {
                self.page_tab_event(&plugin, &name, Some(doc), event);
            }
        }
        let Some(process) = self
            .plugins
            .as_mut()
            .and_then(|p| p.code.running.get_mut(&plugin))
            .filter(|p| p.running())
        else {
            return;
        };
        let params = Json::object([
            ("page", Json::String(name)),
            ("tab", Json::Number(doc.0 as f64)),
            field,
        ]);
        process.send(messages::notification(method, params), Instant::now());
    }

    fn page_control(&self) -> Option<(DocumentId, Arc<str>)> {
        if !matches!(
            self.focus,
            Focus::Editor | Focus::PageField | Focus::SidebarPage | Focus::PanelPage
        ) {
            return None;
        }
        let doc = self.keyboard_page()?;
        let page = self.plugin_page(doc)?;
        let key = page.focus.as_deref()?;
        if page.detached()
            || self.settings.open
            || self.overlays.has_dialog()
            || self.overlays.picker.open
            || self.overlays.alert.is_some()
            || (self.window.handle.is_some() && !self.window.focused)
        {
            return None;
        }
        let PageState::Ready(tree) = &page.state else {
            return None;
        };
        let node = tree
            .visible(key, &page.view)
            .or_else(|| tree.visible(key.strip_suffix(HIGH)?, &page.view))?;
        if !node.kind.is_control()
            || (matches!(node.kind, NodeKind::Input { .. }) != (self.focus == Focus::PageField))
        {
            return None;
        }
        Some((doc, node.id.clone()?))
    }

    /// 控件焦点变化时才发通知，范围滑块的两个滑钮共用控件标识。
    pub(in crate::app) fn report_page_focus(&mut self) {
        let Some(plugins) = &self.plugins else { return };
        if plugins.pages.iter().next().is_none() {
            return;
        }
        let current = self.page_control();
        #[cfg(target_os = "macos")]
        if let Some(window) = &self.window.handle
            && (current.is_some() || plugins.pages.reported.is_some())
        {
            let label = current.as_ref().and_then(|(doc, id)| {
                let PageState::Ready(tree) = &plugins.pages.get(*doc)?.state else {
                    return None;
                };
                let NodeKind::Button {
                    compact: true,
                    text,
                    tooltip,
                    ..
                } = &tree.find(id)?.kind
                else {
                    return None;
                };
                Some(tooltip.as_ref().unwrap_or(text).as_str())
            });
            crate::macos::publish_page_button(window, label);
        }
        if current == plugins.pages.reported {
            return;
        }
        let Some(plugins) = &mut self.plugins else {
            return;
        };
        let old = std::mem::replace(&mut plugins.pages.reported, current.clone());
        if let Some((doc, _)) = old
            && current.as_ref().is_none_or(|(next, _)| doc != *next)
        {
            self.page_notice(doc, "winc/focused", ("id", Json::Null));
        }
        if let Some((doc, id)) = current {
            self.page_notice(doc, "winc/focused", ("id", Json::String(id.to_string())));
        }
    }

    /// 首次完整布局和重新渲染后报告当前位置，滚动期间合并短时间内的变化。
    pub(crate) fn page_scroll_state(&mut self, doc: DocumentId, near: bool, bars: &mut PageBars) {
        let Some(page) = self.plugin_page_mut(doc) else {
            return;
        };
        if page.view.near_end.is_some_and(|(last, _)| last == near) {
            return;
        }
        let now = Instant::now();
        if let Some((_, next)) = page.view.near_end
            && now < next
        {
            bars.schedule(next);
            return;
        }
        page.view.near_end = Some((near, now + Duration::from_millis(100)));
        self.page_notice(doc, "winc/scrolled", ("nearEnd", Json::Bool(near)));
    }
}
