//! 项目的运行配置（`.winc/run.json`）：在终端面板的标签栏上选择、运行、重新运行和停止，输出显示在
//! 终端标签中。
//!
//! 每个配置最多对应一个标签：再次运行时新标签替换旧标签。程序退出后标签保留，便于查看输出；运行
//! 配置的标签不随现场恢复。没有配置文件时列出从项目文件识别出的命令，不写文件。配置和项目文件都来自
//! 仓库，内容不可信：每个配置第一次运行前和内容改变后都要用户确认（[`RunConfig::approval`]），
//! 只由用户的操作触发运行。
//!
//! 打开的目录和各个附加的目录各有自己的配置，依次列出；配置的工作目录相对于所属的目录。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use winc_config::{
    ConfigProblem, RunConfig, RunPlanError, affects_detected_configs, create_run_configs,
    detected_run_configs, load_run_configs, resolve_run_plan, run_configs_path,
};
use winc_i18n::t;
use winc_pty::protocol::ToHelper;

use super::helper::{Integration, Launch, default_shell_applies, environment, launch, os_bytes};
use super::{HeaderHit, TermTab};
use crate::app::NoticeKind;
use crate::app::debug::DebugEntry;
use crate::app::input::context_menu::menu_below;
use crate::app::input::context_menu::{MenuButton, MenuTarget};
use crate::app::lifecycle::alert::AlertButton;
use crate::app::{App, UserEvent};

mod plugin;

pub(super) use code_plugin::EnvWait;
pub(in crate::app) use code_plugin::PluginTerminal;
#[cfg(all(test, unix))]
pub(in crate::app) use plugin::run_background;
pub(in crate::app) use plugin::{PluginCommandContext, background_process};

/// 传给辅助进程的环境变量，每项是（键，值）。
type Env = Vec<(Vec<u8>, Vec<u8>)>;

/// 终端面板标签栏上运行配置的三个按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunButton {
    /// 配置名和下拉箭头。
    Menu,
    /// 运行；运行中是重新运行。
    Start,
    /// 停止。
    Stop,
}

/// 一个运行配置和它所属的目录。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RunEntry {
    /// 配置所属的目录（打开的目录或附加的目录）：相对的工作目录相对于它，用户同意运行的记录
    /// 也按它区分。
    pub folder: PathBuf,
    pub config: RunConfig,
    /// 配置是从项目文件识别出来的，不是写在配置文件里的。
    pub detected: bool,
    /// 安装任务在内置服务器表中的下标，与同名项目命令区分。
    pub install: Option<u8>,
    /// 插件命令的完整标识，项目配置没有该标识。
    pub plugin: Option<Box<crate::app::plugins::PluginCommand>>,
    /// 由调试模块启动，与同名的项目配置区分。
    pub debug: bool,
    /// 由代码插件经 `winc/openTerminal` 打开，不是任何运行配置，也不能再次运行。
    pub code: bool,
}

impl RunEntry {
    /// 展开配置后使用的工作目录。
    pub(in crate::app) fn working_directory(&self) -> PathBuf {
        run_working_directory(&self.config, &self.folder)
    }

    /// 是否是同一个配置：所属目录和名字相同（内容可能已经改了）。
    fn same(&self, folder: &Path, name: &str) -> bool {
        self.install.is_none()
            && self.plugin.is_none()
            && !self.debug
            && !self.code
            && self.folder == folder
            && self.config.name == name
    }

    /// 是否与 `entry` 是同一个项目配置，或同一个由调试模块启动的命令。
    fn matches(&self, entry: &Self) -> bool {
        if self.code || entry.code {
            return false;
        }
        if self.debug && entry.debug {
            return self.folder == entry.folder && self.config.name == entry.config.name;
        }
        !entry.debug && self.same(&entry.folder, &entry.config.name)
    }
}

/// 正在执行的复合任务计划：阶段之间按顺序等待，同阶段内的任务并行启动。
struct CompoundRun {
    folder: PathBuf,
    name: String,
    pending_stages: VecDeque<Vec<RunEntry>>,
    active: Vec<RunEntry>,
    failed: bool,
}

impl CompoundRun {
    fn is_for(&self, entry: &RunEntry) -> bool {
        self.folder == entry.folder && self.name == entry.config.name
    }
}

/// 返回运行 `entry` 及其所有展开阶段需要核验或记录的许可键与审批原文。
fn plan_approvals(entry: &RunEntry, stages: &[Vec<RunEntry>]) -> Vec<(PathBuf, String)> {
    let mut approvals = vec![(
        trust_key(&entry.folder, &entry.config),
        entry.config.approval(),
    )];
    for sub in stages.iter().flatten() {
        approvals.push((trust_key(&sub.folder, &sub.config), sub.config.approval()));
    }
    approvals
}

/// 窗口中各目录的运行配置。
pub(crate) struct RunConfigs {
    /// 各目录的配置，打开的目录的在前，附加的目录的按添加的顺序在后。
    pub list: Vec<RunEntry>,
    /// 用户选中的配置所属的目录和名字；为 `None` 或已不存在时使用第一个。
    pub selected: Option<(PathBuf, String)>,
    /// 上一次同步运行配置时的活动终端标签 ID，只在切换到不同标签时跟随同步。
    synced_tab: Option<u16>,
    /// 当前正在推进的复合任务（若有）。
    compound: Option<CompoundRun>,
    /// 向后台发出过几次读取；只采用最后一次的结果。
    loads: u64,
    /// 后台读好的配置的通道：发送端交给工作线程，接收端由界面线程轮询。
    results: (mpsc::Sender<Loaded>, mpsc::Receiver<Loaded>),
    /// 等配置读好后在界面线程上继续做的事（运行、打开菜单）。
    after: Vec<AfterLoad>,
}

impl Default for RunConfigs {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            selected: None,
            synced_tab: None,
            compound: None,
            loads: 0,
            results: mpsc::channel(),
            after: Vec::new(),
        }
    }
}

/// 运行配置读好后在界面线程上继续做的事。
type AfterLoad = Box<dyn FnOnce(&mut App)>;

/// 后台读好的运行配置。
struct Loaded {
    /// 第几次读取，和读的是哪些目录的。
    load: u64,
    folders: Vec<PathBuf>,
    list: Vec<RunEntry>,
    debug: Vec<DebugEntry>,
    /// 遇到的问题，每项是一条完整的提示。
    problems: Vec<ConfigProblem>,
    /// 读取之前新建了哪个目录的配置文件，以及结果（是否新建）：见 [`App::edit_run_configs`]。
    created: Option<(PathBuf, std::io::Result<bool>)>,
}

impl RunConfigs {
    /// 当前选中的配置。
    pub fn current(&self) -> Option<&RunEntry> {
        let selected = self.selected.as_ref();
        let chosen =
            selected.and_then(|(folder, name)| self.list.iter().find(|e| e.same(folder, name)));
        chosen.or_else(|| self.list.first())
    }

    /// 返回配置 `entry` 显示的名字：配置来自不止一个目录时前面加上目录名，以「 · 」隔开（与菜单
    /// 副标题中的分隔相同）。
    pub fn label(&self, entry: &RunEntry) -> String {
        let name = entry.config.name.as_str();
        if self.list.iter().all(|e| e.folder == entry.folder) {
            return name.to_owned();
        }
        format!("{} · {name}", winc_editor::display_name(&entry.folder))
    }
}

/// 读取目录 `folders` 中的运行配置和调试配置，返回各目录的配置和遇到的问题。`folders` 的第一个是
/// 打开的目录。
fn load_folders(folders: &[PathBuf]) -> (Vec<RunEntry>, Vec<DebugEntry>, Vec<ConfigProblem>) {
    let mut entries = Vec::new();
    let mut debug = Vec::new();
    let mut messages = Vec::new();
    for folder in folders {
        let (mut list, debugs, problems) = load_run_configs(folder);
        // 配置文件优先；没有文件时列出识别到的命令。文件存在但为空时尊重用户的选择。
        let detected = !winc_backend::fs::exists(run_configs_path(folder));
        if detected {
            list = detected_run_configs(folder);
        }
        entries.extend(list.into_iter().map(|config| RunEntry {
            folder: folder.clone(),
            config,
            detected,
            install: None,
            plugin: None,
            debug: false,
            code: false,
        }));
        debug.extend(debugs.into_iter().map(|config| DebugEntry {
            folder: folder.clone(),
            config,
            file: false,
            target: None,
        }));
        messages.extend(problems);
    }
    messages.sort_by(|a, b| a.path.cmp(&b.path));
    (entries, debug, messages)
}

/// 等辅助进程准备好、知道面板尺寸以后要启动的配置。
pub(super) struct RunStart {
    pub(super) entry: RunEntry,
    pub(super) launch: Launch,
    pub(super) env: Env,
    /// 写在输出之前的命令行。
    pub(super) banner: Vec<u8>,
    /// 标签上显示的名字（见 [`RunConfigs::label`]）。
    pub(super) label: String,
    /// 启动后替换的旧标签（编号）。
    pub(super) replaces: Option<u16>,
    /// 事先为标签保留的编号，没有时启动时再分配。
    pub(super) reserved: Option<u16>,
    /// 事先为标签保留的单调实例号，没有时启动时再分配。
    pub(super) instance: Option<u64>,
    /// 新标签放在后面，不切换面板正在看的标签。
    pub(super) quiet: bool,
}

impl RunStart {
    /// 是否是保留句柄为 `handle` 的插件终端。
    pub(super) fn matches_handle(&self, (tab, instance): (u16, u64)) -> bool {
        self.reserved == Some(tab) && self.instance == Some(instance)
    }
}

/// 运行命令行用的 shell 属于哪一类：决定启动参数和引号规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellKind {
    Posix,
    /// fish：单引号内的 `\` 和 `'` 前要加 `\`。
    Fish,
    /// Nushell：单引号内不能转义，参数写在双引号内。
    Nu,
    PowerShell,
    Cmd,
    /// `wsl.exe`：命令在发行版内由用户的 shell 执行。
    Wsl,
}

/// 按程序名判断 shell 的类别，不认识的按 POSIX shell 处理。
fn shell_kind(program: &[u8]) -> ShellKind {
    let program = String::from_utf8_lossy(program).to_ascii_lowercase();
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    match name.strip_suffix(".exe").unwrap_or(name) {
        "pwsh" | "powershell" => ShellKind::PowerShell,
        "cmd" => ShellKind::Cmd,
        "wsl" => ShellKind::Wsl,
        "fish" => ShellKind::Fish,
        "nu" => ShellKind::Nu,
        _ => ShellKind::Posix,
    }
}

/// 给参数加上 `kind` 对应的 shell 的引号，使它按原样传给程序。
///
/// PowerShell 中的参数一律写成单引号字符串：未加引号的 `,` 构成数组，`@` 开头是展开，`--%`
/// 之后不再解析。以 `=` 开头的参数也加引号，zsh 会把未加引号的 `=name` 换成程序的路径。
fn quote(arg: &str, kind: ShellKind) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c);
    if kind != ShellKind::PowerShell
        && !arg.is_empty()
        && !arg.starts_with('=')
        && arg.chars().all(plain)
    {
        return arg.to_owned();
    }
    match kind {
        ShellKind::Posix | ShellKind::Wsl => format!("'{}'", arg.replace('\'', r"'\''")),
        ShellKind::Fish => format!("'{}'", fish_single(arg)),
        ShellKind::Nu => format!("\"{}\"", nu_double(arg)),
        ShellKind::PowerShell => format!("'{}'", powershell_single(arg)),
        ShellKind::Cmd => format!("\"{}\"", msvcrt_quoted(arg)),
    }
}

/// 返回 cmd 双引号内表示 `text` 的写法。程序按 Microsoft C 运行库的规则拆分命令行：`"` 前的
/// 一串 `\` 要加倍才表示自身，包括结尾的右引号之前的那一串。`"` 本身写成 `""`。
fn msvcrt_quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    let mut backslashes = 0;
    for c in text.chars() {
        match c {
            '\\' => {
                backslashes += 1;
                continue;
            }
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
                quoted.push_str("\"\"");
            }
            _ => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(c);
            }
        }
        backslashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted
}

/// 返回 PowerShell 单引号内表示 `text` 的写法：PowerShell 把 `'` 与 U+2018 至 U+201B 都当作
/// 单引号，各自重复一次。
fn powershell_single(text: &str) -> String {
    let mut literal = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            literal.push(c);
        }
        literal.push(c);
    }
    literal
}

/// 返回 fish 单引号内表示 `text` 的写法：`\` 和 `'` 前加 `\`。
fn fish_single(text: &str) -> String {
    text.replace('\\', r"\\").replace('\'', r"\'")
}

/// 返回 Nushell 双引号内表示 `text` 的写法：`\` 和 `"` 前加 `\`。
fn nu_double(text: &str) -> String {
    text.replace('\\', r"\\").replace('"', r#"\""#)
}

/// 拼出交给 shell 的命令行：命令加上加了引号的参数。
fn command_line(config: &RunConfig, kind: ShellKind) -> String {
    let mut line = config.command.clone();
    for arg in &config.args {
        line.push(' ');
        line.push_str(&quote(arg, kind));
    }
    line
}

/// 返回启动方式 `launch` 使用的 shell 的类别。
fn launch_kind(launch: &Launch, windows: bool) -> ShellKind {
    match &launch.program {
        Some(program) => shell_kind(program),
        None if windows => ShellKind::PowerShell,
        None => ShellKind::Posix,
    }
}

/// 返回写在输出之前的一行：淡色的命令行，工作目录不是打开的目录时写在后面。
///
/// 这一行带 shell 集成的命令边界标记（OSC 133 `A`、`B`，行尾 `C`），与终端里输入的命令一样
/// 成为一个命令块：滚动时命令行吸顶，程序退出后由辅助进程写入结束标记和退出码。配置来自项目
/// 仓库，控制字符换成空格，不能借此改写终端的内容。
fn banner(config: &RunConfig, kind: ShellKind) -> Vec<u8> {
    let mut line = format!("▶ {}", command_line(config, kind));
    if let Some(cwd) = config.cwd.as_deref().filter(|cwd| *cwd != ".") {
        line.push_str(&format!("  ({cwd})"));
    }
    let line: String = (line.chars())
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("\x1b]133;A\x07\x1b]133;B\x07\x1b[2m{line}\x1b[0m\r\n\x1b]133;C\x07").into_bytes()
}

/// 返回运行 `config` 的启动方式和完整的环境变量；`env` 是继承的环境。
///
/// 命令由用户的 shell 执行，和在终端里输入一样可以使用别名、管道和配置文件设置的 `PATH`。环境变量
/// 不经 `wsl.exe` 传递，在发行版内的命令行中设置。`root` 在远端主机上时命令在那台主机上运行，
/// 环境变量也在那里设置（见 [`remote::remote_run`]），`env` 原样交给本机的 `ssh`。
///
/// `terminal` 为假时 POSIX shell 以 `-c` 运行，不读取登录脚本，环境由调用方给出。`plugin` 在运行
/// 插件命令时给出取机密值的环境变量名：它们经 `WSLENV` 传入发行版，在远程主机上由标准输入给出，见
/// [`plugin::secret_input`]。
fn run_launch_mode(
    config: &RunConfig,
    root: &Path,
    shell: Option<&str>,
    windows: bool,
    mut env: Env,
    terminal: bool,
    plugin: Option<&[&str]>,
) -> (Launch, Env) {
    // 项目的运行配置在远端主机上由那里的登录 shell 执行。
    if plugin.is_none()
        && terminal
        && let Some(launch) = remote::remote_run(config, root)
    {
        return (launch, env);
    }
    let dir = run_working_directory(config, root);
    if let Some(at) = winc_backend::locate(&dir) {
        return (
            plugin::remote_run_launch(
                &at,
                config,
                terminal,
                plugin.is_some(),
                plugin.unwrap_or_default(),
            ),
            env,
        );
    }
    let secrets = plugin.unwrap_or_default();
    let plugin = plugin.is_some();
    let dir = os_bytes(dir.as_os_str());
    // 默认 shell 是本机的命令：目录在 WSL 发行版中时命令在发行版内运行。
    let shell = shell.filter(|_| default_shell_applies(&dir, windows));
    let mut launch = launch(shell, dir, windows, Integration::Off);
    let kind = launch_kind(&launch, windows);
    let line = command_line(config, kind);
    let args: Vec<String> = match kind {
        ShellKind::Posix | ShellKind::Fish | ShellKind::Nu if terminal => {
            vec!["-i".into(), "-c".into(), line]
        }
        ShellKind::Posix | ShellKind::Fish | ShellKind::Nu => vec!["-c".into(), line],
        ShellKind::PowerShell if plugin && windows => vec![
            "-NoLogo".into(),
            "-EncodedCommand".into(),
            winc_backend::remote::encode_powershell(&line),
        ],
        ShellKind::PowerShell => vec!["-NoLogo".into(), "-Command".into(), line],
        ShellKind::Cmd if plugin && windows => vec![
            "/D".into(),
            "/V:OFF".into(),
            "/S".into(),
            "/C".into(),
            format!("\"{line}\""),
        ],
        ShellKind::Cmd if windows => vec!["/S".into(), "/C".into(), format!("\"{line}\"")],
        ShellKind::Cmd => vec!["/C".into(), line],
        ShellKind::Wsl => {
            let script = if terminal {
                r#"command=$1; shift; exec env -- "$@" "${SHELL:-/bin/sh}" -lic "$command""#
            } else {
                r#"command=$1; shift; exec env -- "$@" "${SHELL:-/bin/sh}" -lc "$command""#
            };
            // 插件的命令行按 POSIX shell 的规则写出，交给 `/bin/sh` 执行，登录 shell 只解释固定的
            // 一行，提供登录环境。
            let (command, line) = if plugin {
                let line = match terminal {
                    true => line,
                    false => plugin::watched_line(&line),
                };
                let line = format!("{}={line}", plugin::RUN_LINE);
                (plugin::LOGIN_RUN.to_owned(), Some(line))
            } else {
                (line, None)
            };
            ["--exec", "sh", "-c", script, "sh"]
                .into_iter()
                .map(str::to_owned)
                .chain([command])
                .chain(
                    (config.env.iter())
                        .filter(|(key, _)| !secrets.contains(&key.as_str()))
                        .map(|(key, value)| format!("{key}={value}")),
                )
                .chain(line)
                .collect()
        }
    };
    launch.args.extend(args.into_iter().map(String::into_bytes));
    // cmd 不识别 `\"`，命令行原样传递，不按参数的规则加引号。
    if windows && kind == ShellKind::Cmd {
        let index = launch.args.len() - 1;
        launch
            .args
            .insert(index, winc_pty::protocol::RAW_CMD_TAIL.to_vec());
    }
    // cmd 默认先在当前目录中查找程序，插件命令的工作目录可能是项目或插件目录，只按 `PATH` 查找。
    if plugin && windows && kind == ShellKind::Cmd {
        let key = b"NoDefaultCurrentDirectoryInExePath";
        env.retain(|(old, _)| !old.eq_ignore_ascii_case(key));
        env.push((key.to_vec(), b"1".to_vec()));
    }
    let forwarded = |key: &str| kind != ShellKind::Wsl || secrets.contains(&key);
    for (key, value) in config.env.iter().filter(|(key, _)| forwarded(key)) {
        env.retain(|(old, _)| {
            if windows {
                !old.eq_ignore_ascii_case(key.as_bytes())
            } else {
                old != key.as_bytes()
            }
        });
        env.push((key.clone().into_bytes(), value.clone().into_bytes()));
    }
    if kind == ShellKind::Wsl && !secrets.is_empty() {
        share_with_wsl(&mut env, secrets);
    }
    (launch, env)
}

/// 在 `WSLENV` 中列出 `names`，使 `wsl.exe` 把这些变量传入发行版。`env` 中没有 `WSLENV` 时沿用
/// 本进程的值。
fn share_with_wsl(env: &mut Env, names: &[&str]) {
    let at = (env.iter()).position(|(key, _)| key.eq_ignore_ascii_case(b"WSLENV"));
    let mut list = match at {
        Some(at) => env.remove(at).1,
        None => std::env::var("WSLENV").unwrap_or_default().into_bytes(),
    };
    for name in names {
        if !list.is_empty() {
            list.push(b':');
        }
        list.extend_from_slice(name.as_bytes());
        // `u`：只在从 Windows 进入发行版时传递。
        list.extend_from_slice(b"/u");
    }
    env.push((b"WSLENV".to_vec(), list));
}

fn run_working_directory(config: &RunConfig, root: &Path) -> PathBuf {
    config
        .cwd
        .as_ref()
        .map_or_else(|| root.to_path_buf(), |cwd| root.join(cwd))
}

/// 记录用户同意运行 `config` 时使用的键：同一个文件中的各配置分别记录。
///
/// 名字接在配置文件的路径后面，不用 `Path::join`：名字写成绝对路径时它会取代整个路径，键就
/// 成了别的目录的。
fn trust_key(root: &Path, config: &RunConfig) -> PathBuf {
    let mut key = run_configs_path(root).into_os_string();
    key.push(std::path::MAIN_SEPARATOR_STR);
    key.push(&config.name);
    PathBuf::from(key)
}

impl App {
    /// 在后台重新读取各目录的运行配置；终端模块关着或没有打开目录时清空。
    pub(in crate::app) fn reload_run_configs(&mut self) {
        self.reload_run_configs_then(|_| {});
    }

    /// 同 [`App::reload_run_configs`]，配置读好换上后在界面线程上调用 `after`；期间换了目录时
    /// 不调用。
    pub(in crate::app) fn reload_run_configs_then(
        &mut self,
        after: impl FnOnce(&mut App) + 'static,
    ) {
        self.load_run_configs_then(None, after);
    }

    /// 同 [`App::reload_run_configs_then`]，给出 `create` 时先在后台为这个目录新建配置文件
    /// （[`create_run_configs`]）再读取。目录可能在远端主机上，读写都不在界面线程上进行。
    fn load_run_configs_then(
        &mut self,
        create: Option<PathBuf>,
        after: impl FnOnce(&mut App) + 'static,
    ) {
        self.run.loads += 1;
        self.run.after.push(Box::new(after));
        let load = self.run.loads;
        let folders = self.run_folders();
        if folders.is_empty() && create.is_none() {
            self.debug.entries.clear();
            self.run_configs_loaded(Vec::new(), Vec::new());
            return;
        }
        let sender = self.run.results.0.clone();
        self.spawn_then(UserEvent::RunConfigsLoaded, move || {
            let created = create.map(|folder| {
                let result = create_run_configs(&folder);
                (folder, result)
            });
            let (list, debug, problems) = load_folders(&folders);
            let _ = sender.send(Loaded {
                load,
                folders,
                list,
                debug,
                problems,
                created,
            });
        });
    }

    /// 返回读取运行配置的目录：打开的目录在前，其后是附加的目录；终端模块关着时为空。
    pub(in crate::app) fn run_folders(&self) -> Vec<PathBuf> {
        let workspace = self.editor.workspace.as_ref();
        let folders = workspace.filter(|_| self.terminal_enabled()).into_iter();
        folders
            .flat_map(|ws| ws.folders().map(Path::to_path_buf))
            .collect()
    }

    /// 收取后台读好的运行配置：只采用最后一次读取的，期间换了目录的丢弃。新建配置文件的结果
    /// 总是处理（[`App::run_configs_created`]）。
    pub(in crate::app) fn poll_run_configs(&mut self) {
        while let Ok(loaded) = self.run.results.1.try_recv() {
            if let Some((folder, result)) = loaded.created {
                self.run_configs_created(folder, result);
            }
            if loaded.load != self.run.loads {
                continue;
            }
            if self.run_folders() == loaded.folders {
                self.debug.entries = loaded.debug;
                self.run_configs_loaded(loaded.list, loaded.problems);
            } else {
                self.run.after.clear();
            }
        }
    }

    /// 换上读好的运行配置，报告其中新出现的问题，再做等着它的事。
    fn run_configs_loaded(&mut self, list: Vec<RunEntry>, problems: Vec<ConfigProblem>) {
        let changed = self.run.list != list;
        self.run.list = list;
        self.update_config_notice(&problems, |p| p.path.ends_with(".winc/run.json"));
        if changed {
            self.relayout();
            self.request_redraw();
        }
        for after in std::mem::take(&mut self.run.after) {
            after(self);
        }
    }

    /// 打开另一个目录时换上它的运行配置和现场中选中的配置（`run` 是名字，`folder` 是所属的附加
    /// 目录，见 [`App::session_run`]）；读好之前没有配置。
    pub(in crate::app) fn switch_run_configs(
        &mut self,
        run: Option<String>,
        folder: Option<PathBuf>,
    ) {
        let root = self.editor.root().map(Path::to_path_buf);
        self.run.selected = run
            .zip(folder.or(root))
            .map(|(name, folder)| (folder, name));
        self.run.synced_tab = None;
        self.run.compound = None;
        self.run.list.clear();
        self.debug.entries.clear();
        self.run.after.clear();
        self.reload_run_configs();
    }

    /// 窗口建好时读取运行配置和上次选中的配置：启动时恢复的目录不经过 `open_folder_now`。
    pub(in crate::app) fn load_run_configs_for_window(&mut self) {
        let session = self.current_session();
        let run = session.map(|s| (s.run.clone(), s.run_folder.clone()));
        let (run, folder) = run.unwrap_or_default();
        self.switch_run_configs(run, folder);
    }

    /// 返回现场中记下的选中的配置：名字，和不在打开的目录中时所属的目录（在打开的目录中时只记
    /// 名字，与只有一个目录时相同）。
    pub(in crate::app) fn session_run(&self) -> (Option<String>, Option<PathBuf>) {
        let Some((folder, name)) = self.run.selected.clone() else {
            return (None, None);
        };
        let root = self.editor.root();
        (
            Some(name),
            (root != Some(folder.as_path())).then_some(folder),
        )
    }

    /// 一批文件变化里有某个目录的运行配置文件时重新读取。
    pub(in crate::app) fn run_configs_changed(&mut self, rescan: bool, paths: &[PathBuf]) {
        let Some(workspace) = &self.editor.workspace else {
            return;
        };
        let affected = |path: &PathBuf| {
            (workspace.folders()).any(|folder| {
                *path == run_configs_path(folder) || affects_detected_configs(folder, path)
            })
        };
        if rescan || paths.iter().any(affected) {
            self.reload_run_configs();
        }
    }

    /// 配置 `entry` 的程序还在运行时返回（终端在第几栏，终端的编号），终端可以是拆分出的。
    fn running_config(&self, entry: &RunEntry) -> Option<(usize, u16)> {
        if self.terminal.crashed {
            return None;
        }
        let running = |tab: &TermTab| {
            tab.ended.is_none() && tab.run.as_ref().is_some_and(|run| run.matches(entry))
        };
        (0..self.terminal.group_count()).find_map(|at| {
            let mut panes = self.terminal.group_tabs(at).iter().flat_map(TermTab::panes);
            Some((at, panes.find(|tab| running(tab))?.id))
        })
    }

    /// 当前选中的配置是否正在运行。
    pub(crate) fn run_config_running(&self) -> bool {
        (self.run.current()).is_some_and(|entry| {
            self.running_config(entry).is_some()
                || self.run.compound.as_ref().is_some_and(|compound| {
                    compound.is_for(entry)
                        && compound
                            .active
                            .iter()
                            .any(|sub| self.running_config(sub).is_some())
                })
        })
    }

    /// 运行当前选中的配置，已在运行时结束后重新运行；还没有配置时打开配置文件。
    pub(in crate::app) fn run_current_config(&mut self) {
        self.reload_run_configs_then(Self::run_loaded_config);
    }

    /// 展开 `entry` 对应的执行计划（按阶段排列）：普通配置返回单阶段，复合配置展开其依赖图。
    fn resolve_entry_stages(&self, entry: &RunEntry) -> Result<Vec<Vec<RunEntry>>, RunPlanError> {
        if entry.config.depends_on.is_empty() {
            return Ok(vec![vec![entry.clone()]]);
        }
        let folder_configs: Vec<RunConfig> = self
            .run
            .list
            .iter()
            .filter(|item| item.folder == entry.folder)
            .map(|item| item.config.clone())
            .collect();
        let stages = resolve_run_plan(&folder_configs, &entry.config.name)?;
        Ok(stages
            .into_iter()
            .map(|stage| {
                stage
                    .into_iter()
                    .map(|cfg| RunEntry {
                        folder: entry.folder.clone(),
                        config: cfg.clone(),
                        detected: entry.detected,
                        install: None,
                        plugin: None,
                        debug: false,
                        code: false,
                    })
                    .collect()
            })
            .collect())
    }

    /// 运行刚读好的配置里当前选中的一个：第一次运行或内容变了时先询问。
    fn run_loaded_config(&mut self) {
        let Some(entry) = self.run.current().cloned() else {
            self.edit_run_configs();
            return;
        };
        let stages = match self.resolve_entry_stages(&entry) {
            Ok(stages) => stages,
            Err(RunPlanError::Missing(name)) => {
                self.notify(
                    NoticeKind::Error,
                    t!("config-run-unknown-dependency", name = name),
                );
                return;
            }
            Err(RunPlanError::Cycle(cycle)) => {
                self.notify(
                    NoticeKind::Error,
                    t!("config-run-dependency-cycle", cycle = cycle.join(" -> ")),
                );
                return;
            }
        };
        let all_trusted = plan_approvals(&entry, &stages)
            .iter()
            .all(|(key, approval)| self.state.command_approved(key, approval));
        // 没有窗口（测试）时无法询问，也不会有用户的操作触发运行。
        if all_trusted || self.window.handle.is_none() {
            self.start_resolved_run(entry, stages);
            return;
        }
        let label = self.run.label(&entry);
        let message = t!("terminal-run-confirm", name = label);
        let mut detail = if entry.detected {
            t!("terminal-run-confirm-detected").to_owned()
        } else {
            t!("terminal-run-confirm-detail").to_owned()
        };
        for sub in stages.iter().flatten() {
            let config = &sub.config;
            let command = command_line(config, ShellKind::Posix);
            detail.push_str("\n\n");
            detail.push_str(&t!("terminal-run-confirm-command", command = command));
            if let Some(cwd) = config.cwd.as_deref().filter(|cwd| *cwd != ".") {
                detail.push('\n');
                detail.push_str(&t!("terminal-run-confirm-cwd", cwd = cwd));
            }
            for (key, value) in &config.env {
                detail.push('\n');
                let variable = format!("{key}={value}");
                detail.push_str(&t!("terminal-run-confirm-env", variable = variable));
            }
        }
        // 运行不是破坏性操作，按钮用普通样式。
        let buttons = vec![
            AlertButton::new(t!("terminal-run-confirm-action")),
            AlertButton::cancel(t!("common-cancel")),
        ];
        self.show_alert(&message, &detail, buttons, None, move |index, _| {
            (index == 0).then(|| UserEvent::RunApproved(Box::new(entry.clone())))
        });
    }

    /// 确认框上同意运行 `entry`：记下来，内容不变时不再询问。
    pub(crate) fn approved_run(&mut self, entry: RunEntry) {
        let Ok(stages) = self.resolve_entry_stages(&entry) else {
            return;
        };
        let approvals = plan_approvals(&entry, &stages);
        self.update_state(move |state| {
            for (key, approval) in approvals {
                state.approve_command_only(&key, &approval);
            }
        });
        self.start_resolved_run(entry, stages);
    }

    /// 按已解析的阶段列表启动运行；单任务直接走 `start_run`，多阶段由 `CompoundRun` 接力推进。
    fn start_resolved_run(&mut self, entry: RunEntry, stages: Vec<Vec<RunEntry>>) {
        let mut pending: VecDeque<Vec<RunEntry>> = stages.into();
        let Some(first) = pending.pop_front() else {
            return;
        };
        if entry.config.depends_on.is_empty() && pending.is_empty() && first.len() == 1 {
            if let Some(single) = first.into_iter().next() {
                self.start_run(single);
            }
            return;
        }
        self.run.compound = Some(CompoundRun {
            folder: entry.folder,
            name: entry.config.name,
            pending_stages: pending,
            active: first.clone(),
            failed: false,
        });
        for sub in first {
            self.start_run(sub);
        }
    }

    /// 某个终端标签退出后推进当前复合任务：同阶段全部以 0 退出后启动下一阶段，失败或被停止则中止。
    pub(super) fn advance_compound_run(&mut self, id: u16, code: i32) {
        let Some((run, stopped)) = self
            .terminal
            .by_id(id)
            .and_then(|tab| tab.run.clone().map(|run| (run, tab.stopped)))
        else {
            return;
        };
        let next_stage = {
            let Some(compound) = self.run.compound.as_mut() else {
                return;
            };
            let Some(pos) = compound.active.iter().position(|item| item.matches(&run)) else {
                return;
            };
            compound.active.remove(pos);
            if code != 0 || stopped {
                compound.failed = true;
                compound.pending_stages.clear();
            }
            if !compound.active.is_empty() {
                None
            } else if !compound.failed {
                if let Some(next) = compound.pending_stages.pop_front() {
                    compound.active = next.clone();
                    Some(next)
                } else {
                    self.run.compound = None;
                    None
                }
            } else {
                self.run.compound = None;
                None
            }
        };
        if let Some(stage) = next_stage {
            for sub in stage {
                self.start_run_as(sub, false);
            }
        }
    }

    /// 按用户的操作启动 `entry`，见 [`App::start_run_as`]。
    pub(in crate::app) fn start_run(&mut self, entry: RunEntry) {
        self.start_run_as(entry, true);
    }

    /// 启动 `entry`：还在运行时先停止，退出后再启动；已退出的标签被新标签替换。`asked` 为假时
    /// 不是用户刚刚要求的（停止之后重新启动、复合任务的下一阶段），不切换编辑区的标签。
    pub(super) fn start_run_as(&mut self, entry: RunEntry, asked: bool) {
        if entry.install.is_some() && (!self.lsp_enabled() || !self.terminal_enabled()) {
            return;
        }
        if let Some(command) = &entry.plugin
            && !self.plugin_run_available(command, &entry.folder)
        {
            return;
        }
        // 辅助进程退出了：先恢复其他标签，运行配置的旧标签随之消失。
        if self.terminal.crashed {
            self.restart_terminal_tab();
        }
        // 这个配置的标签在别的栏里：改用那一栏，在原来的标签里重新运行。
        let folder = &entry.folder;
        let has = |tab: &TermTab| {
            tab.run.as_ref().is_some_and(|run| {
                if entry.install.is_some() {
                    run.install == entry.install && run.folder == *folder
                } else if let Some(plugin) = &entry.plugin {
                    run.plugin.as_ref().is_some_and(|old| old.id == plugin.id)
                        && run.folder == *folder
                        && run.config.command == entry.config.command
                        && run.config.args == entry.config.args
                        && run.config.cwd == entry.config.cwd
                } else {
                    run.matches(&entry)
                }
            })
        };
        // 还在运行的优先于已退出的。
        let find = |running: bool| {
            (0..self.terminal.group_count()).find_map(|at| {
                (self.terminal.group_tabs(at).iter().flat_map(TermTab::panes))
                    .find(|pane| has(pane) && pane.ended.is_none() == running)
                    .map(|pane| (at, pane.id, running))
            })
        };
        let old = find(true).or_else(|| find(false));
        if let Some((at, ..)) = old
            && (asked || self.terminal.editor_at(at).is_none())
        {
            self.focus_terminal_group(at);
        }
        if let Some((_, id, true)) = old {
            if let Some(index) = self.terminal.index_of(id) {
                self.activate_terminal_tab(index);
            }
            if entry.install.is_some() {
                self.reveal_run_panel(Some(id), asked);
                return;
            }
            let t = &mut self.terminal;
            if let Some(tab) = t.by_id(id) {
                tab.rerun = true;
                // 退出后按这一次的配置启动：配置文件在运行期间可能已修改。
                tab.run = Some(entry);
            }
            if let Some(client) = &t.client {
                client.send(&ToHelper::Stop { tab: id });
            }
            self.drop_other_tab_state();
            self.reveal_run_panel(Some(id), asked);
            return;
        }
        // 运行配置不经过交互式 shell 的集成脚本，不涉及 Python 环境的加载。
        let prompt = self.config.terminal_prompt != Some(false);
        let base = winc_backend::local::environment();
        let env = environment(base, prompt, &super::python::TermPython::Found, false);
        // 安装时使用默认 shell，避免本机命令被转到配置的 WSL 发行版。
        let shell = self
            .config
            .terminal_shell
            .as_deref()
            .filter(|_| entry.install.is_none());
        let config = &entry.config;
        let plugin_shell = entry
            .plugin
            .as_ref()
            .and_then(|_| plugin::plugin_local_shell(&entry.folder, shell));
        let shell = plugin_shell.as_deref().or(shell);
        let secrets = (entry.plugin.as_deref()).map(crate::app::plugins::secrets::secret_env);
        let (launch, env) = run_launch_mode(
            config,
            &entry.folder,
            shell,
            cfg!(windows),
            env,
            true,
            secrets.as_deref(),
        );
        let mut display;
        let shown = match &entry.plugin {
            Some(plugin)
                if crate::app::plugins::program_platform(Some(&entry.folder))
                    == Some(winc_config::plugin::Platform::Windows) =>
            {
                display = config.clone();
                display.command.clone_from(&plugin.command.run.command);
                &display
            }
            _ => config,
        };
        // 项目的运行配置在远端主机上由那里的登录 shell 执行，插件命令的写法见 `plugin`。
        let kind = match &entry.plugin {
            Some(_) => None,
            None => remote::host_kind(&entry.folder),
        };
        let banner = banner(shown, kind.unwrap_or(launch_kind(&launch, cfg!(windows))));
        let label = self.run.label(&entry);
        let replaces = old.map(|(_, id, _)| id);
        self.terminal.run_queue.push(RunStart {
            entry,
            launch,
            env,
            banner,
            label,
            replaces,
            reserved: None,
            instance: None,
            quiet: false,
        });
        self.reveal_run_panel(replaces, asked);
    }

    /// 显示终端 `old` 所在的面板并启动辅助进程，`old` 不存在时显示默认面板，在编辑区中时切到它的
    /// 标签，不动面板。`switch` 为假时编辑区的标签也不动。面板中的终端不取得焦点，不打断正在进行
    /// 的编辑。
    fn reveal_run_panel(&mut self, old: Option<u16>, switch: bool) {
        let at = (old.and_then(|id| self.terminal.group_of(id)))
            .unwrap_or_else(|| self.ensure_terminal_panel_group());
        match self.terminal.editor_at(at) {
            Some(document) if switch && !self.terminal.group_shown(at) => {
                let focus = self.focus;
                self.focus_editor_terminal_document(document);
                self.set_focus(focus);
            }
            Some(_) => {}
            None => {
                let dock = self.terminal.group_dock(at);
                self.reveal_terminal_dock(dock);
                self.set_dock_open(dock, true);
                self.hide_aux_tab(dock);
            }
        }
        if self.terminal.height <= 0.0 {
            self.terminal.height = super::DEFAULT_HEIGHT;
        }
        self.start_terminal();
        self.terminal_activated();
        self.relayout();
        self.request_redraw();
    }

    /// 停止当前选中的配置，标签保留。
    pub(in crate::app) fn stop_current_config(&mut self) {
        if let Some(entry) = self.run.current().cloned() {
            self.stop_config(&entry);
        }
    }

    /// 停止配置 `entry`，没有运行时不做任何事。
    fn stop_config(&mut self, entry: &RunEntry) {
        if let Some(compound) = self.run.compound.take() {
            if compound.is_for(entry) {
                for sub in &compound.active {
                    self.stop_single_config(sub);
                }
                return;
            }
            self.run.compound = Some(compound);
        }
        self.stop_single_config(entry);
    }

    /// 停止单个运行配置对应的终端标签。
    fn stop_single_config(&mut self, entry: &RunEntry) {
        let Some((at, id)) = self.running_config(entry) else {
            return;
        };
        self.with_terminal_group(at, |app| {
            let t = &mut app.terminal;
            if let Some(tab) = t.by_id(id) {
                tab.rerun = false;
                tab.stopped = true;
            }
            if let Some(client) = &t.client {
                client.send(&ToHelper::Stop { tab: id });
            }
        });
    }

    /// 按下运行配置的按钮。
    pub(crate) fn press_run_button(&mut self, button: RunButton) {
        match button {
            RunButton::Menu => self.reload_run_configs_then(|app| {
                let hit = HeaderHit::Run(RunButton::Menu);
                let menu = app.hits.terminal.iter().find(|(_, h)| *h == hit);
                let Some(&(menu, _)) = menu else {
                    return;
                };
                let at = menu_below(menu);
                app.open_button_menu(MenuButton::RunConfigs, MenuTarget::RunConfigs, at);
            }),
            RunButton::Start => self.run_current_config(),
            RunButton::Stop => self.stop_current_config(),
        }
    }

    /// 选中第 `index` 个配置。
    pub(in crate::app) fn select_run_config(&mut self, index: usize) {
        if let Some(entry) = self.run.list.get(index) {
            self.run.selected = Some((entry.folder.clone(), entry.config.name.clone()));
            self.remember_session();
        }
    }

    /// 记录当前活动终端标签 ID 而不改写已选配置（用于新建标签直接落焦时）。
    pub(super) fn note_active_terminal_tab(&mut self) {
        self.run.synced_tab = self
            .terminal
            .tabs
            .get(self.terminal.active)
            .map(|tab| tab.id);
    }

    /// 切换到其他终端标签时，若该标签对应一个仍存在的项目运行配置，则自动选中它。
    ///
    /// 仅在活动标签变化时同步：在同一标签下通过下拉框手动改选配置后，重新聚焦终端面板不会
    /// 覆盖选择；切到普通终端、安装/插件任务或已删除/改名的配置时保持原选择。
    pub(super) fn sync_run_config_with_active_tab(&mut self) {
        let active = self.terminal.tabs.get(self.terminal.active);
        let id = active.map(|tab| tab.id);
        if self.run.synced_tab == id {
            return;
        }
        self.run.synced_tab = id;
        let Some(run) = active.and_then(|tab| tab.run.as_ref()) else {
            return;
        };
        if run.install.is_some()
            || run.plugin.is_some()
            || run.debug
            || run.code
            || !self
                .run
                .list
                .iter()
                .any(|entry| entry.same(&run.folder, &run.config.name))
        {
            return;
        }
        let target = (run.folder.clone(), run.config.name.clone());
        if self.run.selected.as_ref() != Some(&target) {
            self.run.selected = Some(target);
            self.remember_session();
        }
    }

    /// 打开当前配置所属目录（没有配置时是打开的目录）的运行配置文件，不存在时先用示例新建：这是
    /// 唯一往项目里写文件的地方，由用户的操作触发。文件在后台新建（目录可能在远端主机上），建好
    /// 后打开（[`App::run_configs_created`]）。
    pub(in crate::app) fn edit_run_configs(&mut self) {
        let current = self.run.current().map(|entry| entry.folder.clone());
        if let Some(folder) = current.or_else(|| self.editor.root().map(Path::to_path_buf)) {
            self.edit_run_configs_in(folder);
        }
    }

    /// 同 [`App::edit_run_configs`]，打开目录 `folder` 的配置文件。
    pub(in crate::app) fn edit_run_configs_in(&mut self, folder: PathBuf) {
        self.load_run_configs_then(Some(folder), |_| {});
    }

    /// 后台为目录 `folder` 新建配置文件的结果 `result`（是否新建）：打开文件，新建的文件中的配置
    /// 在读好后记为已同意，失败时提示。
    fn run_configs_created(&mut self, folder: PathBuf, result: std::io::Result<bool>) {
        match result {
            Ok(created) => {
                self.open_path(&run_configs_path(&folder));
                // 刚生成的命令来自 Winc，文件也已打开在用户面前。
                if created {
                    let trust = move |app: &mut App| app.trust_run_configs(&folder);
                    self.run.after.push(Box::new(trust));
                }
            }
            Err(error) => {
                self.notify(
                    NoticeKind::Error,
                    t!("terminal-run-create-failed", error = error.to_string()),
                );
            }
        }
    }

    /// 保存了文档 `id`：是某个目录的运行配置文件时重新读取，并视为用户已经看过其中的命令，运行时
    /// 不再询问。
    pub(in crate::app) fn run_file_saved(&mut self, id: winc_editor::DocumentId) {
        let doc = self.editor.document(id).and_then(|doc| doc.path.as_ref());
        let folder = (self.run_folders().into_iter())
            .find(|folder| doc.is_some_and(|doc| *doc == run_configs_path(folder)));
        if let Some(folder) = folder {
            self.reload_run_configs_then(move |app| app.trust_run_configs(&folder));
        }
    }

    /// 记下目录 `folder` 的配置文件中所有配置的内容，运行时不再询问。
    fn trust_run_configs(&mut self, folder: &Path) {
        let trusted: Vec<(PathBuf, String)> = (self.run.list.iter())
            .filter(|entry| entry.folder == folder)
            .map(|entry| (trust_key(folder, &entry.config), entry.config.approval()))
            .collect();
        self.update_state(move |state| {
            for (key, approval) in &trusted {
                state.approve_command_only(key, approval);
            }
        });
    }

    /// 配置 `entry` 的程序是否正在运行。
    pub(in crate::app) fn config_running(&self, entry: &RunEntry) -> bool {
        self.running_config(entry).is_some()
    }

    pub(in crate::app) fn discard_lsp_installs(&mut self) {
        self.terminal
            .run_queue
            .retain(|start| start.entry.install.is_none());
    }

    /// 编号是 `id` 的运行配置标签的程序退出了：不在眼前时用标签上的小点提醒，失败时再提示一声。
    pub(super) fn run_tab_exited(&mut self, id: u16, code: i32, signal: Option<u8>) {
        self.debug_build_exited(id, code);
        let instance = self.terminal.by_id(id).map(|tab| tab.instance);
        self.code_terminal_exited(id, instance, Some(code), signal);
        if self.code_owns_terminal(id, instance) {
            return;
        }
        let ran = (code == 0)
            .then(|| self.terminal.by_id(id).filter(|tab| !tab.stopped))
            .flatten()
            .and_then(|tab| tab.run.as_ref())
            .and_then(|run| Some((run.plugin.as_deref()?.id.clone(), run.folder.clone())));
        if let Some((command, folder)) = ran {
            self.plugin_command_installed(&command, Some(folder));
        }
        let t = &mut self.terminal;
        let seen = t.group_shown(t.group_at) && t.index_of(id) == Some(t.active);
        let Some(tab) = t.by_id(id).filter(|tab| !tab.stopped) else {
            return;
        };
        let Some(run) = &tab.run else { return };
        if !seen {
            tab.unseen = Some(code != 0);
        }
        if let Some(index) = run.install {
            if self.config.lsp_enabled != Some(true) {
                return;
            }
            if code == 0 {
                let dir = run.folder.clone();
                self.recheck_lsp_install(index, dir);
                return;
            }
        } else if seen {
            return;
        }
        let name = tab.name.clone();
        if code != 0 {
            self.notify(
                NoticeKind::Error,
                t!("terminal-run-failed", name = name.as_str(), code = code),
            );
        }
    }

    /// 关闭已被新终端换下的旧终端 `replaced`。
    pub(super) fn retire_run_tabs(&mut self, replaced: Vec<u16>) {
        for old in replaced {
            if let Some(client) = &self.terminal.client {
                client.send(&ToHelper::Close { tab: old });
            }
            self.forget_terminal_tab(old);
        }
    }
}

#[cfg(test)]
impl super::TerminalPanel {
    /// 测试用：返回等待启动的运行配置列表。
    pub(crate) fn queued_run_configs(&self) -> Vec<&winc_config::RunConfig> {
        self.run_queue
            .iter()
            .map(|start| &start.entry.config)
            .collect()
    }
}

mod code_plugin;
mod debug;
mod remote;
mod script;

#[cfg(test)]
mod tests;
