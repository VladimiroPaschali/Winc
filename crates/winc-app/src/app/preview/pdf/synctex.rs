//! 按文件打开的 PDF 与 TeX 源码之间的对照跳转（`SyncTeX`）。
//!
//! PDF 旁有 TeX 写出的 `<名字>.synctex.gz`（或 `<名字>.synctex`）时：在 PDF 上双击，或按住 ⌘
//! （其他平台为 Ctrl）点击，在相邻的窗格中打开源码对应的行；在 `.tex` 文件中用「LaTeX：在 PDF
//! 中显示」把显示该 PDF 的窗格滚到对应的位置。适用于插件、终端等编译出的 PDF，包括远端主机上的
//! 文件；LaTeX 预览编译出的 PDF 由 `preview::latex` 处理。
//!
//! 对照在第一次用到时在后台读入，按 PDF 文档的版本缓存。重新编译时 PDF 先于对照写完，打开 PDF
//! 时立刻读可能读到上一次的对照；用到时才读没有这个问题。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use winc_core::Lines;
use winc_editor::panes::{Axis, PaneId};
use winc_editor::{DocumentId, PreviewKind, Unsupported};
use winc_i18n::t;
use winc_preview::synctex::Synctex;

use crate::app::{App, UserEvent};

/// 跳到 PDF 上时，基线往上让出的距离（bp），与 LaTeX 预览分栏对齐时相同。
const SYNC_LEAD: f32 = 12.0;

/// 读好的对照和等待读完的跳转。
pub(crate) struct PdfSynctex {
    /// 读过的对照：PDF 的路径到（读时 PDF 文档的版本，对照）；PDF 旁没有对照时为 `None`，同一
    /// 版本不再重读。
    loaded: HashMap<PathBuf, (u64, Option<Arc<Synctex>>)>,
    /// 最近一次跳转的序号：读完时只执行最近一次的跳转。
    serial: u64,
    sender: mpsc::Sender<Loaded>,
    receiver: mpsc::Receiver<Loaded>,
}

impl Default for PdfSynctex {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        PdfSynctex {
            loaded: HashMap::new(),
            serial: 0,
            sender,
            receiver,
        }
    }
}

/// 要做的跳转。
#[derive(Debug, Clone)]
enum Jump {
    /// 从 PDF 第 `page` 页（从 0 起）上的 (`h`, `v`)（bp，从页面左上角算起）回到源码；
    /// `explicit` 为假（双击）时，PDF 旁没有对照不提示：普通的 PDF 上双击不是在找源码。
    Source {
        page: usize,
        h: f32,
        v: f32,
        explicit: bool,
    },
    /// 从源码文件 `file` 的第 `line` 行（从 1 起）到 PDF。
    Pdf { file: PathBuf, line: usize },
}

/// 可能与源码对应的一个 PDF：路径，和打开它的文档及文档的版本。
#[derive(Debug, Clone)]
struct Candidate {
    pdf: PathBuf,
    doc: DocumentId,
    revision: u64,
}

/// 后台读完的对照：跳转的序号、跳转，以及各个 PDF 和读到的对照（没有对照文件时为 `None`）。
struct Loaded {
    serial: u64,
    jump: Jump,
    read: Vec<(Candidate, Option<Arc<Synctex>>)>,
}

/// 读 PDF 文件 `pdf` 旁的对照：先找 `.synctex.gz`，再找 `.synctex`。应在后台线程调用。
fn read_beside(pdf: &Path) -> Option<Synctex> {
    let dir = pdf.parent()?;
    let stem = pdf.file_stem()?.to_str()?;
    ["synctex.gz", "synctex"].iter().find_map(|extension| {
        let path = winc_backend::join(dir, &format!("{stem}.{extension}"));
        let bytes = winc_backend::fs::read(&path).ok()?;
        Synctex::read(&bytes, dir, winc_editor::encoding::region())
    })
}

impl App {
    /// 当前标签是按文件打开的 PDF 时，返回它的路径、文档和版本。
    fn active_pdf(&self) -> Option<Candidate> {
        let doc = self.editor.active()?;
        if doc.unsupported != Some(Unsupported::Pdf) {
            return None;
        }
        Some(Candidate {
            pdf: doc.path.clone()?,
            doc: doc.id,
            revision: doc.revision,
        })
    }

    /// 在按文件打开的 PDF 上点击：按住 ⌘（其他平台为 Ctrl）单击时打开源码中对应的行；其余的
    /// 点击选择文字，双击时同时打开源码中对应的行。返回是否处理了这次点击。
    pub(in crate::app) fn click_pdf_page(&mut self, x: f32, y: f32) -> bool {
        if self.active_pdf().is_none() || !self.preview.pdf.area.contains(x, y) {
            return false;
        }
        let count = self.click_count(x, y);
        let command = if cfg!(target_os = "macos") {
            self.pointer.modifiers.super_key()
        } else {
            self.pointer.modifiers.control_key()
        };
        if command && count == 1 {
            return self.pdf_source_at(x, y, true);
        }
        // 双击选中一个词，同时回到源码（PDF 旁有对照时）。
        self.press_pdf_text(x, y, count);
        if count == 2 {
            self.pdf_source_at(x, y, false);
        }
        true
    }

    /// 打开 PDF 上 (`x`, `y`)（窗口坐标）处对应的源码行；不在页面上时返回 `false`。`explicit`
    /// 见 [`Jump::Source`]。
    fn pdf_source_at(&mut self, x: f32, y: f32, explicit: bool) -> bool {
        let Some(candidate) = self.active_pdf() else {
            return false;
        };
        let Some((page, fx, fy)) = self.preview.pdf.page_at(x, y) else {
            return false;
        };
        let Some(Ok(pages)) = self.preview.pdf.pages.clone() else {
            return false;
        };
        let Some(size) = pages.get(page) else {
            return false;
        };
        let (h, v) = (fx * size.width as f32, fy * size.height as f32);
        let jump = Jump::Source {
            page,
            h,
            v,
            explicit,
        };
        self.synctex_jump(jump, vec![candidate]);
        true
    }

    /// 在显示 PDF 的窗格中显示当前 `.tex` 文件光标所在行对应的位置。
    pub(in crate::app) fn show_latex_line_in_pdf(&mut self) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        let Some(file) = doc.path.clone() else {
            return;
        };
        let (line, _) = doc.text().pos_to_line_col(doc.selection.head);
        let candidates = self.pdf_candidates();
        if candidates.is_empty() {
            self.flash(t!("preview-synctex-no-pdf"));
            return;
        }
        self.synctex_jump(
            Jump::Pdf {
                file,
                line: line + 1,
            },
            candidates,
        );
    }

    /// 是否可以从当前标签跳到 PDF：当前标签是 LaTeX 源码。
    pub(in crate::app) fn can_show_latex_line_in_pdf(&self) -> bool {
        self.editor
            .active()
            .is_some_and(|d| d.preview_kind() == Some(PreviewKind::Latex) && d.path.is_some())
    }

    /// 打开着的 PDF 文档：其他窗格正在显示的在前，其余的在后。
    fn pdf_candidates(&self) -> Vec<Candidate> {
        let shown: Vec<DocumentId> = (self.editor.panes.others.iter())
            .filter_map(|pane| pane.active)
            .collect();
        let mut out: Vec<Candidate> = (self.editor.documents.iter())
            .filter(|d| d.unsupported == Some(Unsupported::Pdf))
            .filter_map(|d| {
                Some(Candidate {
                    pdf: d.path.clone()?,
                    doc: d.id,
                    revision: d.revision,
                })
            })
            .collect();
        out.sort_by_key(|c| !shown.contains(&c.doc));
        out
    }

    /// 按各个 PDF 的对照执行跳转 `jump`：对照都已读好时立刻执行，否则在后台读好后执行。
    fn synctex_jump(&mut self, jump: Jump, candidates: Vec<Candidate>) {
        let synctex = &mut self.preview.synctex;
        synctex.serial += 1;
        let serial = synctex.serial;
        let cached = |c: &Candidate| {
            (synctex.loaded.get(&c.pdf))
                .filter(|(revision, _)| *revision == c.revision)
                .map(|(_, map)| map.clone())
        };
        if let Some(read) = (candidates.iter())
            .map(|c| cached(c).map(|map| (c.clone(), map)))
            .collect::<Option<Vec<_>>>()
        {
            self.finish_synctex_jump(jump, &read);
            return;
        }
        let (sender, proxy) = (synctex.sender.clone(), self.link.proxy.clone());
        winc_editor::background::spawn(move || {
            let mut read = Vec::new();
            for candidate in candidates {
                let map = read_beside(&candidate.pdf).map(Arc::new);
                // 从源码跳到 PDF 时，找到含有这个文件的对照就不再往下读。
                let found = match (&jump, &map) {
                    (Jump::Pdf { file, line }, Some(map)) => map.forward(file, *line).is_some(),
                    _ => false,
                };
                read.push((candidate, map));
                if found {
                    break;
                }
            }
            let loaded = Loaded { serial, jump, read };
            if sender.send(loaded).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::Synctex);
            }
        });
    }

    /// 收下后台读好的对照，执行最近一次的跳转。
    pub(crate) fn poll_synctex(&mut self) {
        while let Ok(loaded) = self.preview.synctex.receiver.try_recv() {
            for (candidate, map) in &loaded.read {
                let entry = (candidate.revision, map.clone());
                (self.preview.synctex.loaded).insert(candidate.pdf.clone(), entry);
            }
            if loaded.serial == self.preview.synctex.serial {
                self.finish_synctex_jump(loaded.jump, &loaded.read);
            }
        }
    }

    /// 按读到的对照 `read` 执行跳转 `jump`；找不到对照或位置时提示原因。
    fn finish_synctex_jump(&mut self, jump: Jump, read: &[(Candidate, Option<Arc<Synctex>>)]) {
        if read.iter().all(|(_, map)| map.is_none()) {
            if !matches!(
                jump,
                Jump::Source {
                    explicit: false,
                    ..
                }
            ) {
                self.flash(t!("preview-synctex-missing"));
            }
            return;
        }
        match jump {
            Jump::Source { page, h, v, .. } => {
                let found = (read.iter()).find_map(|(_, map)| map.as_ref()?.inverse(page, h, v));
                match found {
                    Some((file, line)) => self.show_source_beside(&file, line),
                    None => self.flash(t!("preview-synctex-not-found")),
                }
            }
            Jump::Pdf { file, line } => {
                let found = read.iter().find_map(|(candidate, map)| {
                    let (page, _, v) = map.as_ref()?.forward(&file, line)?;
                    Some((candidate.clone(), page, v))
                });
                match found {
                    Some((candidate, page, v)) => self.reveal_in_pdf(&candidate, page, v),
                    None => self.flash(t!("preview-synctex-not-found")),
                }
            }
        }
    }

    /// 在 PDF 以外的窗格中打开文件 `file` 的第 `line` 行（从 1 起）：已经在其他窗格中显示它时用
    /// 那个窗格，否则用相邻的窗格；没有拆分时向右拆分。
    fn show_source_beside(&mut self, file: &Path, line: usize) {
        // 双击时开始的拖选属于 PDF 所在的窗格，换到源码的窗格前结束它。
        self.pointer.drag = crate::app::Drag::None;
        let pdf = self.editor.active().map(|d| d.id);
        let showing = |pane: &&winc_editor::panes::PaneTabs| {
            (pane.active.and_then(|id| self.editor.document(id)))
                .is_some_and(|d| d.path.as_deref() == Some(file))
        };
        let pane: Option<PaneId> = self.editor.panes.others.iter().find(showing).map(|p| p.id);
        let created = match pane {
            Some(pane) => {
                self.focus_pane(pane);
                false
            }
            None if self.editor.panes.is_split() => {
                self.cycle_pane(true);
                false
            }
            None => {
                self.split_editor(Axis::Row);
                true
            }
        };
        self.show_source_line(file, line);
        // 拆分出的窗格先显示着 PDF：源码打开后把它从这个窗格中关掉，PDF 留在原来的窗格。
        if created
            && let Some(pdf) = pdf
            && self.editor.active().is_some_and(|d| d.id != pdf)
            && let Some(index) = self.editor.tabs().iter().position(|d| d.id == pdf)
        {
            self.editor.close(index);
            self.relayout();
        }
        self.request_redraw();
    }

    /// 在显示 PDF `candidate` 的窗格中滚到第 `page` 页（从 0 起）纵向 `v`（bp）处；PDF 不在其他
    /// 窗格中显示时在相邻的窗格中打开它。焦点留在源码中。
    fn reveal_in_pdf(&mut self, candidate: &Candidate, page: usize, v: f32) {
        let source = self.editor.panes.focused;
        let pane = (self.editor.panes.others.iter())
            .find(|pane| pane.tabs.contains(&candidate.doc))
            .map(|pane| pane.id);
        let jump = (candidate.pdf.clone(), page, (v - SYNC_LEAD).max(0.0));
        match pane {
            Some(pane) => self.with_pane(pane, |app| {
                if app.editor.active().map(|d| d.id) != Some(candidate.doc)
                    && let Some(index) = app.editor.index_of(candidate.doc)
                {
                    app.activate_tab(index);
                }
                app.preview.pdf.jump = Some(jump);
            }),
            None => {
                self.open_path_beside(&candidate.pdf);
                self.preview.pdf.jump = Some(jump);
                self.focus_pane(source);
            }
        }
        self.request_redraw();
    }
}
