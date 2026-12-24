//! 代码插件在文档各行上显示的标注：行尾的文字与行号栏的图标，由 `winc/setDecorations` 设置，
//! 点击时发出 `winc/decorationClicked`。
//!
//! 标注按文档保存，文档关闭或进程停止时去掉，与颜色和行标记共用字节限额。没有标注的文档绘制时
//! 只多一次空表的查询。

use winc_editor::{Document, DocumentId};

use super::messages::{Inbound, MAX_INTEGER, Reason, integer, plain, valid_id};
use super::*;
use crate::app::lsp::Shift;
use crate::app::plugins::interface::builtin_icon;
use crate::app::plugins::pages::Tone;
use crate::icons::Icon;

const METHOD: &str = "winc/setDecorations";
/// 一条消息中最多的标注数。
pub(super) const MAX_ITEMS: usize = 10_000;
/// 行尾文字最多保留的字符数。
pub(super) const MAX_TEXT: usize = 200;
/// 悬停提示最多保留的字符数。
pub(super) const MAX_TOOLTIP: usize = 1000;

/// 一行上的一个标注，行尾文字与图标至少有一个。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Note {
    /// 标注版本中的行，从 0 起。
    line: usize,
    /// 行尾的文字，空串表示没有。
    pub(crate) text: Box<str>,
    /// 行号栏的图标。
    pub(crate) icon: Option<Icon>,
    /// 文字与图标的颜色，没有时用淡色。
    pub(crate) tone: Option<Tone>,
    /// 悬停提示，空串表示没有。
    tooltip: Box<str>,
    /// 点击时发回的标识，没有时不能点击。
    id: Option<Box<str>>,
}

impl Note {
    /// 鼠标指着标注时是否有提示或可以点击。
    pub(crate) fn responds(&self) -> bool {
        self.id.is_some() || !self.tooltip.is_empty()
    }
}

/// 屏幕上一个标注的位置信息，鼠标据此找到它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoteKey {
    /// 标注所属的一次 `winc/setDecorations` 的序号。
    serial: u64,
    /// 在该次标注中的序号。
    index: usize,
    /// 当前文本中的行，从 0 起。
    line: usize,
}

/// `winc/setDecorations` 的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NotesUpdate {
    document: u64,
    revision: u64,
    /// 按行排列，同一行内保持给出的先后。
    items: Vec<Note>,
}

/// 一个插件为一个文档给出的标注。
#[derive(Debug)]
struct Provider {
    owner: std::sync::Weak<()>,
    serial: u64,
    /// 标注对应的文档版本。
    revision: u64,
    /// 该版本文本的行数。
    lines: usize,
    items: Vec<Note>,
}

/// 一个文档的标注，按插件标识排列。
#[derive(Debug, Default)]
pub(super) struct Notes(BTreeMap<String, Provider>);

impl Notes {
    pub(super) fn contains(&self, name: &str) -> bool {
        (self.0.get(name)).is_some_and(|provider| provider.owner.strong_count() != 0)
    }

    pub(super) fn bytes(&self) -> usize {
        let note = |note: &Note| {
            note.text.len() + note.tooltip.len() + note.id.as_ref().map_or(0, |id| id.len())
        };
        (self.0.iter())
            .map(|(name, provider)| {
                name.capacity()
                    + 256
                    + provider.items.capacity() * size_of::<Note>()
                    + provider.items.iter().map(note).sum::<usize>()
            })
            .sum()
    }
}

/// 去掉插件 `plugin` 为文档 `id` 给出的标注。
pub(super) fn forget_notes(notes: &mut HashMap<DocumentId, Notes>, id: DocumentId, plugin: &str) {
    if let Some(entry) = notes.get_mut(&id) {
        entry.0.remove(plugin);
        if entry.0.is_empty() {
            notes.remove(&id);
        }
    }
}

/// 一帧中绘制的标注：各插件的标注与标注版本之后的修改。
#[derive(Debug, Default)]
pub(crate) struct ShownNotes<'a>(Vec<(&'a Provider, Option<Shift>)>);

impl<'a> ShownNotes<'a> {
    /// 当前文本第 `line` 行上的标注。
    pub(crate) fn on(&self, line: usize) -> impl Iterator<Item = (NoteKey, &'a Note)> {
        self.0.iter().flat_map(move |&(provider, shift)| {
            let marked = match shift {
                None => Some(line),
                // 整行移到别处的标注只显示在移到的行上。
                Some(shift) => (shift.map(line).map(|(marked, _)| marked))
                    .filter(|&at| shift.forward(at).is_some_and(|(back, _)| back == line)),
            };
            let items = &provider.items;
            let range = marked.map_or(0..0, |marked| {
                items.partition_point(|note| note.line < marked)
                    ..items.partition_point(|note| note.line <= marked)
            });
            range.map(move |index| {
                let key = NoteKey {
                    serial: provider.serial,
                    index,
                    line,
                };
                (key, &items[index])
            })
        })
    }
}

/// 读取一个标注。
fn note(item: &Json) -> Option<Note> {
    let line = integer(item.get("line"), 1.0, MAX_INTEGER)?;
    let text = |key, max, multiline| match item.get(key) {
        None | Some(Json::Null) => Some(Box::default()),
        Some(Json::String(text)) => Some(Box::from(plain(text, max, multiline).trim())),
        Some(_) => None,
    };
    let icon = match item.get("icon") {
        None | Some(Json::Null) => None,
        Some(icon) => Some(builtin_icon(icon.as_str()?.strip_prefix("winc:")?)?),
    };
    let tone = match item.get("tone") {
        None | Some(Json::Null) => None,
        Some(tone) => Some(Tone::parse(tone.as_str()?)?),
    };
    let id = match item.get("id") {
        None | Some(Json::Null) => None,
        Some(id) => Some(Box::from(id.as_str().filter(|id| valid_id(id))?)),
    };
    let note = Note {
        line: usize::try_from(line).ok()? - 1,
        text: text("text", MAX_TEXT, false)?,
        icon,
        tone,
        tooltip: text("tooltip", MAX_TOOLTIP, true)?,
        id,
    };
    (note.icon.is_some() || !note.text.is_empty()).then_some(note)
}

/// 读取 `winc/setDecorations` 的参数。
pub(super) fn set_decorations(params: &Json) -> Result<Inbound, Reason> {
    let bad = |field| Reason::BadParams {
        method: METHOD,
        field,
    };
    let number = |field| integer(params.get(field), 0.0, MAX_INTEGER).ok_or_else(|| bad(field));
    let mut items = (params.get("items").and_then(Json::as_array))
        .filter(|items| items.len() <= MAX_ITEMS)
        .and_then(|items| items.iter().map(note).collect::<Option<Vec<_>>>())
        .ok_or_else(|| bad("items"))?;
    items.sort_by_key(|note| note.line);
    Ok(Inbound::SetDecorations(NotesUpdate {
        document: number("document")?,
        revision: number("revision")?,
        items,
    }))
}

impl App {
    /// 以 `update` 替换插件 `plugin` 为文档给出的标注。版本须是最近发给插件的版本之一，且不早于
    /// 此前标注的版本，否则忽略。插件没有跟踪该文档时写入输出记录。
    pub(super) fn code_set_decorations(&mut self, plugin: &str, update: NotesUpdate) {
        let id = DocumentId(update.document);
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        let code = &mut plugins.code;
        let Some(process) = code.running.get_mut(plugin) else {
            return;
        };
        let followed = (process.followed.get_mut(&id))
            .filter(|_| self.editor.plugin_document_index(id).is_some());
        let Some(followed) = followed else {
            let text = t!(
                "plugin-log-code-decorations-unfollowed",
                document = update.document
            );
            return self.code_log(plugin, &text);
        };
        if followed.refresh != decorations::Refresh::Current {
            return;
        }
        let sent = followed.sent.iter().find(|&&(at, _)| at == update.revision);
        let Some(&(_, lines)) = sent else {
            return;
        };
        if (followed.annotated).is_some_and(|last| update.revision < last) {
            return;
        }
        followed.annotated = Some(update.revision);
        let mut items = update.items;
        items.truncate(items.partition_point(|note| note.line < lines));
        if items.is_empty() {
            forget_notes(&mut code.notes, id, plugin);
        } else {
            code.note_serial += 1;
            let provider = Provider {
                owner: Arc::downgrade(&process.owner),
                serial: code.note_serial,
                revision: update.revision,
                lines,
                items,
            };
            let notes = code.notes.entry(id).or_default();
            notes.0.insert(plugin.to_owned(), provider);
        }
        code.trim(id, &self.editor);
        self.request_redraw();
    }

    /// 文档 `doc` 这一帧要绘制的标注，没有时为空。
    pub(crate) fn plugin_notes(&self, doc: &Document) -> ShownNotes<'_> {
        let notes = (self.plugins.as_ref()).and_then(|p| p.code.notes.get(&doc.id));
        let Some(notes) = notes else {
            return ShownNotes::default();
        };
        let shown = (notes.0.values())
            .filter(|provider| provider.owner.strong_count() != 0)
            .filter_map(|provider| {
                if provider.revision == doc.revision {
                    return Some((provider, None));
                }
                let edit = doc.byte_span_since(provider.revision)?;
                let shift = Shift::new(doc.text().rope()?, &edit, provider.lines)?;
                Some((provider, Some(shift)))
            });
        ShownNotes(shown.collect())
    }

    /// 当前文档中 `key` 所指的标注及其插件。标注已被替换或进程已停止时为 `None`。
    fn plugin_note(&self, key: NoteKey) -> Option<(&str, &Note)> {
        let notes = &self.plugins.as_ref()?.code.notes;
        let (plugin, provider) = (notes.get(&self.editor.active()?.id)?.0.iter())
            .find(|(_, provider)| provider.serial == key.serial)?;
        (provider.owner.strong_count() != 0)
            .then(|| Some((plugin.as_str(), provider.items.get(key.index)?)))?
    }

    /// `key` 所指的标注是否可以点击。
    pub(in crate::app) fn plugin_note_clickable(&self, key: NoteKey) -> bool {
        (self.plugin_note(key)).is_some_and(|(_, note)| note.id.is_some())
    }

    /// `key` 所指的标注的悬停提示及其位置，没有提示时为 `None`。
    pub(crate) fn plugin_note_tip(&self, key: NoteKey) -> Option<(Rect, String)> {
        let (_, note) = self.plugin_note(key)?;
        let (x, y) = self.mouse();
        let shown = |(rect, at): &&(Rect, NoteKey)| *at == key && rect.contains(x, y);
        let rect = self.hits.plugin_notes.iter().find(shown)?.0;
        (!note.tooltip.is_empty()).then(|| (rect, note.tooltip.to_string()))
    }

    /// 点击了 `key` 所指的标注：记下用户的操作并发出 `winc/decorationClicked`，返回标注是否
    /// 可以点击。
    pub(in crate::app) fn plugin_note_clicked(&mut self, key: NoteKey) -> bool {
        let Some((plugin, note)) = self.plugin_note(key) else {
            return false;
        };
        let Some((id, doc)) = note.id.as_ref().zip(self.editor.active()) else {
            return false;
        };
        let number = |n: u64| Json::Number(n as f64);
        let params = Json::object([
            ("document", number(doc.id.0)),
            ("revision", number(doc.revision)),
            ("line", number(key.line as u64 + 1)),
            ("id", Json::String(id.to_string())),
        ]);
        let plugin = plugin.to_owned();
        self.code_interacted(&plugin);
        self.code_send(&plugin, "winc/decorationClicked", params);
        true
    }
}
