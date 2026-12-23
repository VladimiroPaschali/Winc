//! 批注版本和历史由插件维护，未确认的操作只叠加在本地。

use super::*;
use objects::{Point, colour, integer, scalar};
use pages::ButtonImage;
use std::collections::HashSet;

/// 声明中的工具与初始选项。尺寸和透明度按原始位保存。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Tool {
    pub(crate) kind: &'static str,
    pub(crate) title: Option<Arc<str>>,
    pub(crate) icon: Option<ButtonImage>,
    pub(crate) rgb: u32,
    weight: u64,
    pub(super) opacity: u64,
    pub(super) pressure: bool,
}
impl Tool {
    pub(in crate::app::plugins) fn bytes(&self) -> usize {
        self.title.as_ref().map_or(0, |s| s.len() + 32)
            + self.icon.as_ref().map_or(0, ButtonImage::bytes)
    }
    pub(super) fn read(
        list: &Json,
        mut icon: impl FnMut(&Json) -> Option<ButtonImage>,
    ) -> Option<Option<Arc<[Self]>>> {
        let list = list.as_array()?;
        if list.len() > 32 {
            return None;
        }
        let mut tools = Vec::new();
        for v in list {
            let name = v.get("kind")?.as_str()?;
            let Some(&kind) = objects::TOOLS.iter().find(|&&k| k == name) else {
                continue;
            };
            if tools.iter().any(|t: &Tool| t.kind == kind) {
                return None;
            }
            let high = kind == "highlighter";
            let text = kind == "text";
            let rgb = match v.get("color") {
                Some(raw) => colour(raw)?,
                None => match kind {
                    "pen" => 0x2563eb,
                    "highlighter" => 0xfacc15,
                    "text" => 0x111827,
                    _ => 0xdc2626,
                },
            };
            let weight = match (text, v.get(if text { "fontSize" } else { "width" })) {
                (true, Some(n)) => scalar(n, 4., 512.)?,
                (_, Some(n)) => scalar(n, 0.25, 200.)?,
                _ if high || text => 14.,
                _ => 2.,
            };
            let opacity = match v.get("opacity") {
                Some(n) => scalar(n, 0., 1.)?,
                None if high => 0.4,
                None => 1.,
            };
            let title = v
                .get("title")
                .and_then(Json::as_str)
                .map(|s| Arc::from(messages::plain(s, 128, false)));
            tools.push(Self {
                kind,
                rgb,
                weight: weight.to_bits(),
                opacity: opacity.to_bits(),
                title,
                icon: v.get("icon").and_then(&mut icon),
                pressure: match v.get("pressure") {
                    None => true,
                    Some(p) => p.as_bool()?,
                },
            });
        }
        Some((!tools.is_empty()).then(|| tools.into()))
    }
    pub(crate) fn size(&self) -> f64 {
        f64::from_bits(self.weight)
    }
    pub(super) fn mark(&self) -> Mark {
        Mark {
            id: "".into(),
            kind: self.kind,
            rgb: self.rgb,
            weight: self.size(),
            opacity: f64::from_bits(self.opacity),
            samples: Vec::new(),
            rect: [0.; 4],
            text: "".into(),
        }
    }
}

/// 工具栏中可通过键盘操作的按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Button {
    Tool(usize),
    Colour,
    Smaller,
    Larger,
    Undo,
    Redo,
    Save,
    Revert,
}

/// 当前窗口会话中的选项与键盘焦点。
#[derive(Clone)]
pub(crate) struct Toolbar {
    pub(crate) tools: Arc<[Tool]>,
    pub(crate) active: usize,
    pub(crate) focus: Option<usize>,
    pub(crate) confirm: Option<u64>,
    pub(crate) undo: bool,
    pub(crate) redo: bool,
    pub(crate) locked: bool,
    pub(crate) busy: bool,
    pub(crate) file: bool,
    pub(crate) dirty: bool,
}
impl Toolbar {
    pub(crate) fn buttons(&self) -> impl Iterator<Item = Button> {
        use Button::*;
        (0..self.tools.len())
            .map(Tool)
            .chain([Colour, Smaller, Larger, Undo, Redo])
            .chain(self.file.then_some([Save, Revert]).into_iter().flatten())
    }
    pub(crate) fn enabled(&self, b: Button) -> bool {
        if self.locked {
            return false;
        }
        match b {
            Button::Undo => self.undo,
            Button::Redo => self.redo,
            Button::Save | Button::Revert => !self.busy && self.dirty,
            Button::Tool(i) => i < self.tools.len(),
            _ => !matches!(self.tools[self.active].kind, "select" | "eraser"),
        }
    }
}
#[derive(Clone, Copy, Default)]
pub(super) struct History {
    pub version: u64,
    pub dirty: bool,
    pub undo: bool,
    pub redo: bool,
}
impl History {
    pub fn read(v: &Json, edit: bool) -> Option<Self> {
        Some(Self {
            version: integer(v, "version")?,
            dirty: edit && v.get("dirty")?.as_bool()?,
            undo: v.get("canUndo")?.as_bool()?,
            redo: v.get("canRedo")?.as_bool()?,
        })
    }
}

#[derive(Clone)]
pub(super) struct Operation {
    pub kind: &'static str,
    pub index: usize,
    pub mark: Option<Arc<Mark>>,
    pub delta: Point,
}
impl Operation {
    pub fn bytes(&self) -> usize {
        512 + self
            .mark
            .as_ref()
            .map_or(0, |m| m.bytes() + m.samples.len() * 64 + m.text.len() * 6)
    }
    pub(super) fn recovery(self) -> String {
        if let Some(mark) = &self.mark
            && mark.stroke()
            && matches!(self.kind, "add" | "replace")
        {
            let mut bytes = Vec::with_capacity(mark.samples.len() * 10);
            for &(x, y, p) in &mark.samples {
                bytes.extend((x as f32).to_le_bytes());
                bytes.extend((y as f32).to_le_bytes());
                bytes.extend(
                    p.map_or(u16::MAX, |v| (v * 65534.).round() as u16)
                        .to_le_bytes(),
                );
            }
            return Json::object([
                ("kind", string(self.kind)),
                ("index", number(self.index as u64)),
                ("id", string(&mark.id)),
                ("tool", string(mark.kind)),
                ("width", Json::Number(mark.weight)),
                ("rgb", number(mark.rgb.into())),
                ("opacity", Json::Number(mark.opacity)),
                ("xyF32PressureU16LE", string(&host::encode_base64(&bytes))),
            ])
            .compact();
        }
        self.json().compact()
    }
    fn json(self) -> Json {
        let mut f = vec![("kind", string(self.kind))];
        if let Some(m) = self.mark {
            f.push(("index", number(self.index as u64)));
            match self.kind {
                "add" | "replace" => {
                    f.push(("object", m.json()));
                    if self.kind == "replace" {
                        f.push(("id", string(&m.id)))
                    }
                }
                _ => {
                    f.push(("ids", Json::Array(vec![string(&m.id)])));
                    if self.kind == "move" {
                        f.extend([
                            ("dx", Json::Number(self.delta.0)),
                            ("dy", Json::Number(self.delta.1)),
                        ])
                    }
                }
            }
        }
        Json::object(f)
    }
    pub fn request(self, id: u64, view: u64, snapshot: u64, version: u64, seq: u64) -> String {
        Json::object([
            ("jsonrpc", string("2.0")),
            ("id", number(id)),
            ("method", string("winc/viewEdit")),
            (
                "params",
                Json::object([
                    ("view", number(view)),
                    ("snapshot", number(snapshot)),
                    ("version", number(version)),
                    ("sequence", number(seq)),
                    ("operation", self.json()),
                ]),
            ),
        ])
        .compact()
    }
}
pub(super) struct Caption {
    pub index: usize,
    pub mark: Mark,
    pub input: pages::PageField,
    pub paint: crate::plugin_page::FieldPaint,
}

pub(super) struct EditorState {
    pub bar: Toolbar,
    pub history: History,
    pub seq: u64,
    pub queue: VecDeque<Operation>,
    pub published: Option<u64>,
    pub crossed_save: bool,
    pub retrying: bool,
    pub incomplete: bool,
    pub journal: VecDeque<String>,
    pub missing: HashSet<usize>,
    pub layers: HashMap<usize, Arc<Layer>>,
    pub selected: Option<(usize, Arc<Mark>)>,
    pub drag: Option<gesture::DragInk>,
    pub caption: Option<Box<Caption>>,
    pub submitted: Option<(u64, Box<Caption>)>,
    /// 解码期间只保留最新版本的最后一次报告。
    pub after_reply: Option<(u64, bool)>,
    pub uncertain: bool,
    pub revert: Option<u64>,
    pub rejected: u64,
}

impl EditorState {
    pub fn new(tools: Arc<[Tool]>, history: History, file: bool) -> Self {
        let active = tools.iter().position(|t| t.kind == "select").unwrap_or(0);
        Self {
            history,
            bar: Toolbar {
                tools,
                active,
                focus: None,
                confirm: None,
                undo: history.undo,
                redo: history.redo,
                locked: false,
                busy: false,
                file,
                dirty: history.dirty,
            },
            seq: 0,
            queue: VecDeque::new(),
            published: None,
            crossed_save: false,
            retrying: false,
            incomplete: false,
            journal: VecDeque::new(),
            layers: HashMap::new(),
            missing: HashSet::new(),
            selected: None,
            drag: None,
            caption: None,
            submitted: None,
            after_reply: None,
            uncertain: false,
            revert: None,
            rejected: 0,
        }
    }
    pub fn report(&mut self, version: u64, dirty: bool, decoding: bool) -> bool {
        if self.revert.is_some() || self.uncertain || version < self.history.version {
            return false;
        }
        if self.crossed_save && self.published.is_some_and(|v| version > v) {
            self.crossed_save = false;
            if !dirty {
                return false;
            }
        }
        if self.retrying && !decoding {
            return false;
        }
        if decoding {
            if self.after_reply.is_none_or(|(n, _)| version >= n) {
                self.after_reply = Some((version, dirty));
                return dirty;
            }
            return false;
        }
        if version == self.history.version
            && !dirty
            && self.history.dirty
            && self.published.is_none()
        {
            return false;
        }
        if version > self.history.version {
            self.bar.confirm = None;
            self.history.version = version;
            self.layers.clear();
            self.missing.clear();
            self.selected = None;
        }
        self.history.dirty = dirty;
        dirty || !self.pending()
    }

    pub fn complete_edit(&mut self, seq: u64, history: Option<History>) -> bool {
        self.retrying = false;
        self.seq = seq;
        self.queue.pop_front();
        if let Some(history) = history {
            if history.version != self.history.version {
                self.bar.confirm = None;
            }
            self.history = history;
            if self.published.is_some_and(|v| history.version > v) {
                self.history.dirty = true;
            }
        } else {
            self.crossed_save = false;
            while self
                .queue
                .front()
                .is_some_and(|op| matches!(op.kind, "undo" | "redo"))
            {
                self.queue.pop_front();
                if let Some((n, _)) = &mut self.submitted
                    && *n > seq
                {
                    *n -= 1;
                }
            }
        }
        if let Some((version, dirty)) = self.after_reply.take() {
            self.report(version, dirty, false);
        }
        if self.submitted.as_ref().is_some_and(|(n, _)| *n == seq)
            && let Some((_, caption)) = self.submitted.take()
            && history.is_none()
        {
            self.caption = Some(caption);
            return true;
        }
        false
    }

    pub fn pending(&self) -> bool {
        self.drag.is_some() || self.caption.is_some() || !self.queue.is_empty() || self.uncertain
    }
    pub fn push(&mut self, op: Operation) -> bool {
        self.bar.confirm = None;
        if self.queue.len() >= 32
            || self.queue.iter().map(Operation::bytes).sum::<usize>() + op.bytes() > 2 << 20
        {
            return false;
        }
        self.queue.push_back(op);
        true
    }
    /// 恢复记录保留能容纳的最近操作。仅确认的操作进入记录。
    pub fn record(&mut self, entry: String) {
        if !self.history.dirty {
            self.journal.clear();
            self.incomplete = false;
            return;
        }
        if entry.len() + 1 > JOURNAL_BYTES {
            self.incomplete = true;
            return;
        }
        let mut bytes = self.journal.iter().map(|s| s.len() + 1).sum::<usize>() + entry.len() + 1;
        while bytes > JOURNAL_BYTES {
            let Some(old) = self.journal.pop_front() else {
                return;
            };
            self.incomplete = true;
            bytes -= old.len() + 1;
        }
        self.journal.push_back(entry);
    }
    pub fn store(&mut self, index: usize, layer: Arc<Layer>) -> bool {
        self.layers.remove(&index);
        if self.layers.values().map(|l| l.bytes).sum::<usize>() + layer.bytes > 16 << 20 {
            self.missing.insert(index);
            return false;
        }
        self.layers.insert(index, layer);
        true
    }
    pub fn change(&mut self, b: Button) {
        self.bar.confirm = None;
        if let Button::Tool(i) = b {
            if i < self.bar.tools.len() {
                self.bar.active = i;
                self.selected = None;
            }
            return;
        }
        let tool = &mut Arc::make_mut(&mut self.bar.tools)[self.bar.active];
        if b == Button::Colour {
            const PALETTE: [u32; 9] = [
                0x111827, 0xffffff, 0xdc2626, 0xf97316, 0xfacc15, 0x16a34a, 0x0891b2, 0x2563eb,
                0x9333ea,
            ];
            let n = PALETTE
                .iter()
                .position(|&c| tool.rgb == c)
                .map_or(0, |n| (n + 1) % PALETTE.len());
            tool.rgb = PALETTE[n]
        } else {
            let (min, max) = if tool.kind == "text" {
                (4., 512.)
            } else {
                (0.25, 200.)
            };
            let size = tool.size();
            let step = if size <= 1. {
                0.25
            } else if size <= 20. {
                1.
            } else {
                2.
            };
            tool.weight = (size + if b == Button::Larger { step } else { -step })
                .clamp(min, max)
                .to_bits()
        }
    }

    pub fn need(&self, visible: &[usize]) -> Option<Kind> {
        if self.uncertain {
            return None;
        }
        if !self.queue.is_empty() {
            return Some(Kind::Edit(self.history.version, self.seq + 1));
        }
        if let Some(snapshot) = self.revert {
            return Some(Kind::Revert(snapshot, self.history.version));
        }
        visible.iter().find_map(|&i| {
            if self.missing.contains(&i) {
                return None;
            }
            let start = self.layers.get(&i).map_or(Some(0), |l| l.next)?;
            Some(Kind::Objects(i, self.history.version, start))
        })
    }
}

pub(super) struct Context {
    operation: Option<Operation>,
    pub index: usize,
    pub page: geometry::Page,
    pub layer: Option<Arc<Layer>>,
}
pub(super) struct Change {
    pub record: String,
    pub history: History,
    pub put: Option<(usize, Arc<Layer>)>,
    pub invalidate: Vec<usize>,
}
impl Context {
    pub fn decode(self, kind: Kind, v: &Json, pages: usize) -> Option<Answer> {
        let loaded = self.layer.is_some();
        let old = || self.layer.map(Arc::unwrap_or_clone).unwrap_or_default();
        if let Kind::Objects(i, version, start) = kind {
            return Some(Answer::Objects(
                Arc::new(old().chunk(v, self.page, version, start)?),
                i,
            ));
        }
        let Kind::Edit(version, seq) = kind else {
            return None;
        };
        let history = History::read(v, true)?;
        if history.version <= version || integer(v, "sequence")? != seq {
            return None;
        }
        let mut change = Change {
            record: self.operation?.recovery(),
            history,
            put: None,
            invalidate: Vec::new(),
        };
        let index =
            |n: &Json| messages::integer(Some(n), 0., (pages - 1) as f64).map(|i| i as usize);
        if let Some(list) = v.get("invalidate") {
            let list = list.as_array()?;
            if list.len() > pages {
                return None;
            }
            change.invalidate = list.iter().map(index).collect::<Option<_>>()?;
        } else {
            let list = v.get("changes")?.as_array()?;
            if list.len() > pages {
                return None;
            }
            if let [item] = list
                && index(item.get("index")?)? == self.index
            {
                let layer = old();
                if loaded && layer.next.is_none() {
                    change.put = Some((self.index, Arc::new(layer.update(item, self.page)?)))
                } else {
                    change.invalidate.push(self.index)
                }
            } else {
                for item in list {
                    change.invalidate.push(index(item.get("index")?)?)
                }
            }
        }
        Some(Answer::Edited(change))
    }
}

impl Mount {
    pub(super) fn sync_dirty(&self, app: &mut App) {
        if let Some(e) = &self.edit {
            app.sync_ink(self.doc, e.history.version, e.history.dirty || e.pending());
        }
    }
    pub(super) fn edit_context(&self, kind: Kind) -> Option<Context> {
        let e = self.edit.as_ref()?;
        let index = match kind {
            Kind::Objects(i, ..) => i,
            Kind::Edit(..) => e.queue.front()?.index,
            _ => return None,
        };
        Some(Context {
            operation: e.queue.front().cloned(),
            index,
            page: *self.book.as_ref()?.pages.get(index)?,
            layer: e.layers.get(&index).cloned(),
        })
    }
}
