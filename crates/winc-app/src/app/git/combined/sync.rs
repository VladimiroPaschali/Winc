//! 合并差异各段跟随编辑器中的修改。

use super::*;

impl App {
    /// 右侧跟着的编辑器文档有了新版本、需要重新比较的段（见 `App::sync_diff_source`）：每帧
    /// 只换进这些段，不逐段换进换出。
    pub(super) fn combined_out_of_sync(&self) -> Vec<usize> {
        let Some(tab) = self.combined_tab() else {
            return Vec::new();
        };
        // 每帧对每一段查找：开销不随打开的文档数增加。
        let mut revisions = HashMap::new();
        for doc in &self.editor.documents {
            if let Some(path) = &doc.path {
                revisions.entry(path.as_os_str()).or_insert(doc.revision);
            }
        }
        if revisions.is_empty() {
            return Vec::new();
        }
        (tab.sections.iter().enumerate())
            .filter_map(|(i, section)| {
                let Body::Ready(view) = &section.body else {
                    return None;
                };
                let now = *revisions.get(view.new.path.as_ref()?.as_os_str())?;
                (view.source != Some(now)).then_some(i)
            })
            .collect()
    }
}
