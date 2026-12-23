//! 从项目文件识别常用命令：只读取项目根目录的标记文件，不执行任何程序。项目可以在本机，也可以
//! 在远端主机上（虚拟路径），文件都经 `winc_backend::fs` 读取，远端的读取要等待网络，须在后台线程
//! 上调用。
//!
//! 只列有证据能用的命令：项目脚本是作者声明的；运行类命令要找到入口，测试类命令要找到测试，证据不足
//! 就不列。不检查工具是否已安装：主程序的 `PATH` 不一定和用户的 shell 相同，提前判断容易误判。
//!
//! 结果只作为建议，运行前仍由用户确认。脚本名和包名来自项目文件，内容不可信，含 shell 特殊字符的
//! 名字直接跳过（[`safe_name`]）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use winc_backend::fs::Kind;

use crate::json::Json;

/// 一个来源最多列出的脚本或目标数（个）：下拉菜单一屏放得下，其余由用户写进配置文件。
const MAX_SCRIPTS: usize = 6;

/// 总共最多列出的命令数（个）：多语言仓库的下拉菜单也保持在一屏以内。
const MAX_COMMANDS: usize = 12;

/// 优先列出的脚本和目标，按日常使用的顺序排列。
const COMMON_SCRIPTS: &[&str] = &["dev", "start", "serve", "run", "build", "test", "lint"];

/// 根目录下决定识别结果的文件名；这些文件变化时要重新识别。
const MARKERS: &[&str] = &[
    "package.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "deno.json",
    "deno.jsonc",
    "Cargo.toml",
    "go.mod",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "manage.py",
    "main.py",
    "app.py",
    "uv.lock",
    "poetry.lock",
    "pytest.ini",
    "pom.xml",
    "mvnw",
    "build.gradle",
    "build.gradle.kts",
    "gradlew",
    "Gemfile",
    "Rakefile",
    "composer.json",
    "artisan",
    "Package.swift",
    "pubspec.yaml",
    "mix.exs",
    "build.zig",
    "CMakeLists.txt",
    "Makefile",
    "makefile",
    "justfile",
];

/// 根目录下决定识别结果的文件扩展名。
const MARKER_EXTENSIONS: &[&str] = &["csproj", "fsproj", "vbproj", "sln"];

/// `path` 是否是项目根目录 `root` 下决定识别结果的文件。
pub(super) fn is_marker(root: &Path, path: &Path) -> bool {
    if path.parent() != Some(root) {
        return false;
    }
    let named = (path.file_name().and_then(|name| name.to_str()))
        .is_some_and(|name| MARKERS.contains(&name));
    let extension = path.extension().and_then(|extension| extension.to_str());
    named || extension.is_some_and(|extension| MARKER_EXTENSIONS.contains(&extension))
}

/// 返回项目 `root` 的常用命令，每项是（名字，命令）。
pub(super) fn detect_commands(root: &Path) -> Vec<(String, String)> {
    let sources = [
        node, deno, rust, go, python, maven, gradle, dotnet, ruby, php, swift, dart, elixir, zig,
        cmake, make, just,
    ];
    let project = Project::new(root);
    let mut commands: Vec<(String, String)> = Vec::new();
    for found in sources.into_iter().flat_map(|source| source(&project)) {
        // `deno.json` 和 `deno.jsonc` 可能声明同一个任务。
        if !commands.contains(&found) {
            commands.push(found);
        }
    }
    commands.truncate(MAX_COMMANDS);
    // 不同来源可能同名（`npm run test` 和 `cargo test`）：都标上工具，名字唯一且能看出区别。
    let labelled = commands.iter().map(|(name, command)| {
        let shared = commands.iter().filter(|(other, _)| other == name).count() > 1;
        let label = if shared {
            format!("{name} ({})", tool(command))
        } else {
            name.clone()
        };
        (label, command.clone())
    });
    labelled.collect()
}

/// 返回命令实际使用的工具：`-m` 指定的模块，否则是程序名（去掉 `./`）。
fn tool(command: &str) -> &str {
    let mut words = command.split_whitespace();
    let module = words.clone().skip_while(|word| *word != "-m").nth(1);
    let program = words.next().unwrap_or_default();
    module.unwrap_or_else(|| program.trim_start_matches("./"))
}

fn entry(name: &str, command: impl Into<String>) -> (String, String) {
    (name.to_owned(), command.into())
}

/// 名字能否不加引号拼进命令行：只含字母、数字和常见的分隔符，且不以 `-` 开头。
pub(super) fn safe_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_-:.+/@".contains(c);
    !name.is_empty() && !name.starts_with('-') && name.chars().all(allowed)
}

/// 把脚本或目标的名字排好序：常用的在前，去掉不安全的名字，保留前几个。
fn pick_scripts<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let names: Vec<&str> = names.into_iter().filter(|name| safe_name(name)).collect();
    let common = (COMMON_SCRIPTS.iter().copied()).filter(|name| names.contains(name));
    let others = names
        .iter()
        .copied()
        .filter(|n| !COMMON_SCRIPTS.contains(n));
    common.chain(others).take(MAX_SCRIPTS).collect()
}

/// 识别时读取的项目：根目录，以及事先列出的根目录各项。
///
/// 标记文件大多在根目录下：列一次目录就知道哪些存在，不存在的不再逐个查看。远端主机上每次查看都
/// 要一次网络往返，这样往返的次数取决于项目中实际有的标记文件，而不是要查看的文件名的个数。
struct Project<'a> {
    root: &'a Path,
    /// 根目录各项的名字和种类（不跟随符号链接）。列不出时为 `None`，此时逐个查看。
    entries: Option<Vec<(OsString, Kind)>>,
    /// 命令是否在 Windows 上运行：远端主机按那台主机的系统判断，本机按本机的系统判断。
    windows: bool,
}

impl<'a> Project<'a> {
    fn new(root: &'a Path) -> Self {
        let entries = winc_backend::fs::read_dir(root).ok();
        let entries = entries.map(|dir| dir.flatten().map(|e| (e.name, e.kind)).collect());
        let host = winc_backend::locate(root).and_then(|at| winc_backend::remote::host(&at.target));
        let windows = host.map_or(cfg!(windows), winc_backend::remote::Host::is_windows);
        Self {
            root,
            entries,
            windows,
        }
    }

    /// 返回根目录下的 `name`（可以含 `/`）的种类，跟随符号链接。不存在或无法确定时为 `None`。
    ///
    /// 第一段不在列出的各项中时不再查看。根目录下的普通文件和目录直接采用列出的种类，符号链接和
    /// 更深的路径再查看一次。
    fn kind(&self, name: &str) -> Option<Kind> {
        let (first, nested) = name
            .split_once('/')
            .map_or((name, false), |(first, _)| (first, true));
        if let Some(entries) = &self.entries {
            let kind = entries.iter().find(|(entry, _)| entry == first)?.1;
            if !nested && kind != Kind::Symlink {
                return Some(kind);
            }
        }
        let metadata = winc_backend::fs::metadata(self.root.join(name));
        metadata.ok().map(|metadata| metadata.kind)
    }

    fn exists(&self, name: &str) -> bool {
        self.kind(name).is_some()
    }

    fn is_dir(&self, name: &str) -> bool {
        self.kind(name) == Some(Kind::Dir)
    }

    fn read(&self, name: &str) -> Option<String> {
        match self.exists(name) {
            true => read_text(&self.root.join(name)),
            false => None,
        }
    }

    /// 返回根目录中各项的路径，没能列出根目录时为空。
    fn files(&self) -> Vec<PathBuf> {
        let entries = self.entries.iter().flatten();
        entries.map(|(name, _)| self.root.join(name)).collect()
    }
}

fn read_text(path: &Path) -> Option<String> {
    winc_backend::fs::read_to_string(path).ok()
}

/// 列出目录 `dir` 中各项的路径，按名字排序，列不出时为空。
fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let entries = winc_backend::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten();
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

/// 读取 JSON 文件里对象 `key` 的所有键。
fn json_keys(project: &Project, file: &str, key: &str) -> Vec<String> {
    let parsed = project.read(file).and_then(|text| Json::parse_jsonc(&text));
    let object = parsed.as_ref().and_then(|(json, _)| json.as_object());
    let scripts = object
        .and_then(|object| object.get(key))
        .and_then(Json::as_object);
    scripts.map_or_else(Vec::new, |scripts| scripts.keys().cloned().collect())
}

fn node(project: &Project) -> Vec<(String, String)> {
    let runner = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ]
    .into_iter()
    .find(|(lock, _)| project.exists(lock))
    .map_or("npm", |(_, runner)| runner);
    let scripts = json_keys(project, "package.json", "scripts");
    let names = pick_scripts(scripts.iter().map(String::as_str));
    let run = |name: &&str| entry(name, format!("{runner} run {name}"));
    names.iter().map(run).collect()
}

fn deno(project: &Project) -> Vec<(String, String)> {
    let mut tasks = json_keys(project, "deno.json", "tasks");
    tasks.extend(json_keys(project, "deno.jsonc", "tasks"));
    let names = pick_scripts(tasks.iter().map(String::as_str));
    names
        .iter()
        .map(|name| entry(name, format!("deno task {name}")))
        .collect()
}

/// 返回 Cargo 项目的常用命令。
///
/// 只有 `[workspace]` 的 Cargo.toml 不能直接 `cargo run`：`default-members` 只有一个可运行的成员时
/// 可以，否则为每个可运行的成员列出 `cargo run -p`。
fn rust(project: &Project) -> Vec<(String, String)> {
    let Some(text) = project.read("Cargo.toml") else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    if text.lines().any(|line| line.trim() == "[package]") {
        if cargo_runnable(project.root, &text) {
            commands.push(entry("run", "cargo run"));
        }
    } else {
        let defaults = toml_strings(&text, "default-members");
        let members = if defaults.is_empty() {
            toml_strings(&text, "members")
        } else {
            defaults.clone()
        };
        let runnable = runnable_members(project.root, &members);
        if runnable.len() == 1 && !defaults.is_empty() {
            commands.push(entry("run", "cargo run"));
        } else {
            for name in runnable.iter().take(MAX_SCRIPTS) {
                commands.push(entry(
                    &format!("run {name}"),
                    format!("cargo run -p {name}"),
                ));
            }
        }
    }
    commands.push(entry("check", "cargo check"));
    commands.push(entry("test", "cargo test"));
    commands
}

/// 读取 TOML 中字符串数组 `key` 的各项，只处理 `Cargo.toml` 里 `members` 这样的简单写法。
fn toml_strings(text: &str, key: &str) -> Vec<String> {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let value = line.trim_start().strip_prefix(key).map(str::trim_start);
        if value.is_some_and(|value| value.starts_with('=')) {
            let list = text[offset..].split(']').next().unwrap_or_default();
            return (list.split('"').skip(1).step_by(2).map(str::to_owned)).collect();
        }
        offset += line.len();
    }
    Vec::new()
}

/// 返回成员目录 `members`（可以以 `/*` 结尾）中可运行的包名，按目录名排序。
fn runnable_members(root: &Path, members: &[String]) -> Vec<String> {
    let mut dirs = Vec::new();
    for member in members {
        match member.strip_suffix("/*") {
            Some(parent) => dirs.extend(sorted_entries(&root.join(parent))),
            None => dirs.push(root.join(member)),
        }
    }
    let names = dirs.iter().filter_map(|dir| {
        let text = read_text(&dir.join("Cargo.toml"))?;
        cargo_runnable(dir, &text)
            .then(|| package_name(&text))
            .flatten()
    });
    names.filter(|name| safe_name(name)).collect()
}

/// 目录 `dir` 的 Cargo 包（清单内容 `text`）有没有可执行目标。
fn cargo_runnable(dir: &Path, text: &str) -> bool {
    text.contains("[[bin]]")
        || winc_backend::fs::exists(dir.join("src/main.rs"))
        || winc_backend::fs::is_dir(dir.join("src/bin"))
}

/// 返回 `[package]` 一节里的 `name`。
pub(super) fn package_name(text: &str) -> Option<String> {
    let section = text.split_once("[package]")?.1;
    let line = section.lines().find(|line| {
        let name = line.trim_start().strip_prefix("name");
        name.is_some_and(|name| name.trim_start().starts_with('='))
    })?;
    line.split('"').nth(1).map(str::to_owned)
}

fn go(project: &Project) -> Vec<(String, String)> {
    if !project.exists("go.mod") {
        return Vec::new();
    }
    let mut commands = Vec::new();
    if go_main(project.files()) {
        commands.push(entry("run", "go run ."));
    } else if project.is_dir("cmd") {
        // 入口放在 `cmd/<名字>/` 是 Go 项目的通行布局。
        let dirs = sorted_entries(&project.root.join("cmd"));
        let mains = dirs.iter().filter(|dir| go_main(sorted_entries(dir)));
        let names = mains
            .filter_map(|dir| dir.file_name()?.to_str())
            .filter(|n| safe_name(n));
        for name in names.take(MAX_SCRIPTS) {
            commands.push(entry(
                &format!("run {name}"),
                format!("go run ./cmd/{name}"),
            ));
        }
    }
    commands.push(entry("build", "go build ./..."));
    commands.push(entry("test", "go test ./..."));
    commands
}

/// 路径 `paths`（同一个目录中的各项）里有没有属于 `main` 包的 Go 文件。
fn go_main(paths: Vec<PathBuf>) -> bool {
    paths.iter().any(|path| {
        path.extension().is_some_and(|extension| extension == "go")
            && read_text(path)
                .is_some_and(|text| text.lines().any(|line| line.trim() == "package main"))
    })
}

/// 返回管理 Python 环境的工具运行解释器的命令：有 `uv.lock` 时为 `uv run python`，有 `poetry.lock`
/// 时为 `poetry run python`，都没有时为 `None`。`exists` 判断根目录下的文件是否存在。
fn python_runner(exists: impl Fn(&str) -> bool) -> Option<&'static str> {
    if exists("uv.lock") {
        Some("uv run python")
    } else if exists("poetry.lock") {
        Some("poetry run python")
    } else {
        None
    }
}

fn python(project: &Project) -> Vec<(String, String)> {
    let exists = |name: &str| project.exists(name);
    let markers = [
        "pyproject.toml",
        "requirements.txt",
        "setup.py",
        "manage.py",
        "main.py",
        "app.py",
    ];
    if !markers.into_iter().any(exists) {
        return Vec::new();
    }
    // Windows 上的解释器叫 `python`，其他系统上 `python` 不一定存在。
    let interpreter = if project.windows { "python" } else { "python3" };
    let runner = python_runner(exists).unwrap_or(interpreter);
    let mut commands = Vec::new();
    if exists("manage.py") {
        commands.push(entry("runserver", format!("{runner} manage.py runserver")));
    }
    for script in ["main.py", "app.py"] {
        if exists(script) {
            commands.push(entry("run", format!("{runner} {script}")));
            break;
        }
    }
    // pytest 不是标准库，要在配置或依赖里看到它才列；否则有测试目录时用标准库的 unittest。
    let mentioned = |file: &str| {
        project
            .read(file)
            .is_some_and(|text| text.contains("pytest"))
    };
    let pytest = exists("pytest.ini")
        || exists("conftest.py")
        || mentioned("pyproject.toml")
        || mentioned("requirements.txt");
    if pytest {
        commands.push(entry("test", format!("{runner} -m pytest")));
    } else if exists("tests") {
        commands.push(entry("test", format!("{runner} -m unittest")));
    }
    commands
}

fn maven(project: &Project) -> Vec<(String, String)> {
    let Some(pom) = project.read("pom.xml") else {
        return Vec::new();
    };
    let tool = if project.exists("mvnw") {
        "./mvnw"
    } else {
        "mvn"
    };
    let mut commands = Vec::new();
    if pom.contains("spring-boot-maven-plugin") {
        commands.push(entry("run", format!("{tool} spring-boot:run")));
    }
    commands.push(entry("build", format!("{tool} compile")));
    if project.is_dir("src/test") {
        commands.push(entry("test", format!("{tool} test")));
    }
    commands
}

fn gradle(project: &Project) -> Vec<(String, String)> {
    let Some(build) = project
        .read("build.gradle")
        .or_else(|| project.read("build.gradle.kts"))
    else {
        return Vec::new();
    };
    let tool = if project.exists("gradlew") {
        "./gradlew"
    } else {
        "gradle"
    };
    // `application` 插件才有 `run` 任务；只看声明插件的写法，不看单词是否出现。
    let application = build.lines().any(|line| {
        let line = line.trim();
        line == "application"
            || line.contains("id 'application'")
            || line.contains("id \"application\"")
            || line.contains("id(\"application\")")
    });
    let mut commands = Vec::new();
    if build.contains("org.springframework.boot") {
        commands.push(entry("run", format!("{tool} bootRun")));
    } else if application {
        commands.push(entry("run", format!("{tool} run")));
    }
    commands.push(entry("build", format!("{tool} build")));
    if project.is_dir("src/test") {
        commands.push(entry("test", format!("{tool} test")));
    }
    commands
}

fn dotnet(project: &Project) -> Vec<(String, String)> {
    let files: Vec<PathBuf> = (project.files().into_iter())
        .filter(|path| {
            let extension = path.extension().and_then(|extension| extension.to_str());
            extension.is_some_and(|extension| MARKER_EXTENSIONS.contains(&extension))
        })
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let texts: Vec<String> = (files.iter()).filter_map(|path| read_text(path)).collect();
    let any = |needle: &str| texts.iter().any(|text| text.contains(needle));
    let mut commands = Vec::new();
    // 只有可执行项目能 `dotnet run`，解决方案和类库不能。
    if any("<OutputType>Exe") || any("<OutputType>WinExe") || any("Microsoft.NET.Sdk.Web") {
        commands.push(entry("run", "dotnet run"));
    }
    commands.push(entry("build", "dotnet build"));
    // 测试项目引用这个包；解决方案里按惯例以 Tests 命名。
    if any("Microsoft.NET.Test.Sdk") || any("Tests.csproj") || any("Test.csproj") {
        commands.push(entry("test", "dotnet test"));
    }
    commands
}

fn ruby(project: &Project) -> Vec<(String, String)> {
    if !project.exists("Gemfile") {
        return Vec::new();
    }
    let mut commands = Vec::new();
    if project.exists("bin/rails") {
        commands.push(entry("server", "bundle exec rails server"));
    }
    if project.exists("spec") {
        commands.push(entry("test", "bundle exec rspec"));
    } else if project
        .read("Rakefile")
        .is_some_and(|text| text.contains("test"))
    {
        commands.push(entry("test", "bundle exec rake test"));
    }
    commands
}

fn php(project: &Project) -> Vec<(String, String)> {
    let mut commands = Vec::new();
    if project.exists("artisan") {
        commands.push(entry("serve", "php artisan serve"));
    }
    let scripts = json_keys(project, "composer.json", "scripts");
    let names = pick_scripts(scripts.iter().map(String::as_str));
    commands.extend(
        names
            .iter()
            .map(|name| entry(name, format!("composer run {name}"))),
    );
    commands
}

fn swift(project: &Project) -> Vec<(String, String)> {
    let Some(package) = project.read("Package.swift") else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    if package.contains(".executable") {
        commands.push(entry("run", "swift run"));
    }
    commands.push(entry("build", "swift build"));
    if project.is_dir("Tests") {
        commands.push(entry("test", "swift test"));
    }
    commands
}

fn dart(project: &Project) -> Vec<(String, String)> {
    let Some(pubspec) = project.read("pubspec.yaml") else {
        return Vec::new();
    };
    let flutter = pubspec
        .lines()
        .any(|line| line.trim_start().starts_with("flutter:"));
    let (tool, entry_point) = if flutter {
        ("flutter", "lib/main.dart")
    } else {
        ("dart", "bin")
    };
    let mut commands = Vec::new();
    if project.exists(entry_point) {
        commands.push(entry("run", format!("{tool} run")));
    }
    if project.is_dir("test") {
        commands.push(entry("test", format!("{tool} test")));
    }
    commands
}

fn elixir(project: &Project) -> Vec<(String, String)> {
    let Some(mix) = project.read("mix.exs") else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    if mix.contains(":phoenix") {
        commands.push(entry("run", "mix phx.server"));
    }
    if project.is_dir("test") {
        commands.push(entry("test", "mix test"));
    }
    commands
}

fn zig(project: &Project) -> Vec<(String, String)> {
    let Some(build) = project.read("build.zig") else {
        return Vec::new();
    };
    // `zig build` 的步骤由构建脚本定义，名字写成字符串。
    let mut commands = Vec::new();
    if build.contains("\"run\"") {
        commands.push(entry("run", "zig build run"));
    }
    commands.push(entry("build", "zig build"));
    if build.contains("\"test\"") {
        commands.push(entry("test", "zig build test"));
    }
    commands
}

fn cmake(project: &Project) -> Vec<(String, String)> {
    let Some(lists) = project.read("CMakeLists.txt") else {
        return Vec::new();
    };
    let mut commands = vec![
        entry("configure", "cmake -S . -B build"),
        entry("build", "cmake --build build"),
    ];
    if lists.contains("enable_testing") || lists.contains("add_test") {
        commands.push(entry("test", "ctest --test-dir build"));
    }
    commands
}

/// 返回 `text` 里顶格写的 `名字:` 规则，用于 Makefile 和 justfile。
fn recipe_names(text: &str) -> Vec<&str> {
    let names = text.lines().filter_map(|line| {
        let (name, rest) = line.split_once(':')?;
        // `:=` 是变量赋值；以 `.` 开头的是 make 的特殊目标（`.PHONY`）。
        (!rest.starts_with('=') && !name.starts_with('.')).then_some(name)
    });
    let mut unique: Vec<&str> = Vec::new();
    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

fn make(project: &Project) -> Vec<(String, String)> {
    let Some(text) = project
        .read("Makefile")
        .or_else(|| project.read("makefile"))
    else {
        return Vec::new();
    };
    let names = pick_scripts(recipe_names(&text));
    names
        .iter()
        .map(|name| entry(name, format!("make {name}")))
        .collect()
}

fn just(project: &Project) -> Vec<(String, String)> {
    let Some(text) = project.read("justfile") else {
        return Vec::new();
    };
    let names = pick_scripts(recipe_names(&text));
    names
        .iter()
        .map(|name| entry(name, format!("just {name}")))
        .collect()
}

#[cfg(test)]
mod tests;
