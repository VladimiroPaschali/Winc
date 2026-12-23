//! 处理启动参数和系统交给应用打开的文件与目录。

use super::*;

impl Winc {
    /// 新启动的 `winc` 把 `targets` 交给了整个应用，按 [`Self::open_targets`] 打开。
    ///
    /// 正在退出时不收，新进程自己打开。
    pub(super) fn launched(
        &mut self,
        event_loop: &ActiveEventLoop,
        launch: crate::instance::Launch,
        answer: std::sync::mpsc::Sender<bool>,
    ) {
        // 答复发不出去：新进程等不及，已经自己打开了。
        if self.quitting.is_some() || answer.send(true).is_err() {
            let _ = answer.send(false);
            return;
        }
        if !launch.folders.is_empty() {
            self.add_folders(event_loop, &launch.folders, launch.token);
            return;
        }
        // 不带目标再次启动：macOS 上切到当前窗口，与点击程序坞图标相同；其他系统上新建窗口。
        let empty = launch.targets.is_empty() && launch.diffs.is_empty();
        if empty && !cfg!(target_os = "macos") {
            self.new_window(event_loop, None, launch.token, true);
            if let Some(app) = self.active_key().and_then(|key| self.by_key(key)) {
                app.raise();
            }
            return;
        }
        let crate::instance::Launch {
            targets,
            diffs,
            merges,
            token,
            wait,
            ..
        } = launch;
        self.open_targets(
            event_loop,
            &targets,
            (&diffs, &merges),
            token,
            wait.then_some(answer),
        );
    }

    /// 把 `--add` 的目录 `folders` 加到当前窗口（最近使用的本机窗口，见 [`Self::local_window`]）。
    ///
    /// 当前窗口开着目录时都加为附加目录；没有开目录时用第一个目录打开项目、其余加入其中，当前
    /// 窗口不是空白窗口时为此新建窗口。远端窗口不接收本机目录。
    fn add_folders(
        &mut self,
        event_loop: &ActiveEventLoop,
        folders: &[PathBuf],
        mut token: Option<String>,
    ) {
        // 新进程已检查过，这里只防住不合规的消息。
        let mut folders = folders.iter().filter(|path| {
            path.is_absolute() && !winc_backend::is_remote(path) && winc_backend::fs::is_dir(path)
        });
        let current = self.local_window();
        let app = |key| {
            self.windows
                .iter()
                .find(|slot| slot.key == key)
                .map(|slot| &slot.app)
        };
        let key = match current {
            Some(key) if app(key).is_some_and(|app| app.editor.root().is_some()) => Some(key),
            _ => {
                let Some(root) = folders.next() else {
                    return;
                };
                match current.filter(|&key| app(key).is_some_and(App::is_blank)) {
                    Some(key) => {
                        if let Some(app) = self.by_key(key) {
                            app.open_folder_now(root);
                        }
                        Some(key)
                    }
                    None => self.new_window(event_loop, Some(root.clone()), token.take(), true),
                }
            }
        };
        let Some(key) = key else {
            return;
        };
        self.activate(key);
        if let Some(app) = self.by_key(key) {
            app.set_activation(token);
            for folder in folders {
                app.add_folder(folder);
            }
            app.raise();
        }
    }

    /// 系统交来了要打开的 `targets`（拖到程序坞的图标上、文件管理器里的「打开方式」、`winc://`
    /// 链接），和之后启动的 `winc` 交来的一样按 [`Self::open_targets`] 打开。
    ///
    /// 正在退出时不理会。
    pub(super) fn opened(&mut self, event_loop: &ActiveEventLoop, targets: &[Target]) {
        if self.quitting.is_some() {
            return;
        }
        let targets = targets.iter().map(|target| Target {
            path: crate::instance::absolute(&target.path),
            ..target.clone()
        });
        self.open_targets(
            event_loop,
            &targets.collect::<Vec<_>>(),
            (&[], &[]),
            None,
            None,
        );
    }

    /// 把 `targets` 和要比较的文件 `diffs` 开在合适的窗口里（窗口见 [`Self::window_for`]，要比较
    /// 的文件按右侧的文件选窗口），开始三路合并 `merges`（结果文件已在 `targets` 中），并把该窗口
    /// 切到前台。
    ///
    /// `token` 是新启动的 winc 交来的激活令牌，`answer` 由打开文件的窗口持有到标签全部关闭。
    pub(super) fn open_targets(
        &mut self,
        event_loop: &ActiveEventLoop,
        targets: &[Target],
        (diffs, merges): (&[crate::cli::Diff], &[crate::cli::Merge]),
        mut token: Option<String>,
        answer: Option<std::sync::mpsc::Sender<bool>>,
    ) {
        if let Some(open) = crate::cli::remote_open(targets) {
            self.open_remote(event_loop, open, token);
            return;
        }
        let rights = diffs.iter().map(|diff| Target::path(diff.right.clone()));
        let chosen: Vec<Target> = targets.iter().cloned().chain(rights).collect();
        let key = match self.window_for(&chosen) {
            Ok(key) => key,
            Err(folder) => {
                self.new_window(event_loop, folder, token.take(), true);
                let Some(key) = self.active_key() else { return };
                key
            }
        };
        self.activate(key);
        if let Some(app) = self.by_key(key) {
            app.set_activation(token);
            app.open_files_for_caller(targets, answer);
            app.open_diffs(diffs);
            app.start_merges(merges);
        }
    }
}
