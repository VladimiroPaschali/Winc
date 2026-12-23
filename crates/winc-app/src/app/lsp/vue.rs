//! Vue 语言服务器与 TypeScript 服务器的配合。
//!
//! Vue 服务器只处理模板，`<script>` 中的类型由加载了 `@vue/typescript-plugin` 的 TypeScript
//! 服务器提供：Vue 服务器以 `tsserver/request` 通知请求客户端代为执行 tsserver 命令。查找时为
//! `.vue` 文档配上带插件的 TypeScript 服务器（[`companion`]），Vue 项目中的脚本文档使用同一个
//! 进程（[`with_plugin`]）；[`Hub`](super::Hub) 在两个进程之间转发命令。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use winc_editor::shell::Shell;
use winc_i18n::t;
use winc_lsp::Server;

use super::ServerKey;

/// Vue 服务器为 TypeScript 服务器提供的插件包名。
const PLUGIN: &str = "@vue/typescript-plugin";

/// 读取 `package.json` 的上限（字节，1 MiB）：清单通常只有几 KiB，上限防止误读巨大的同名文件。
const MANIFEST_LIMIT: u64 = 1 << 20;

/// 返回 `configured`（未配置时为 `None`）解析到程序 `program` 时对应的 `language` 内置服务器。
pub(super) fn preset(
    language: &str,
    configured: Option<&str>,
    program: &Path,
) -> Option<&'static Server> {
    match configured {
        Some(command) => winc_lsp::server_with_command(language, command),
        None => {
            let stem = program.file_stem()?.to_str()?;
            winc_lsp::auto_servers(language).find(|server| server.name == stem)
        }
    }
}

/// 是否为 Vue 内置服务器。
pub(super) fn is_vue(server: &Server) -> bool {
    server.languages.contains(&"vue")
}

/// 是否为加载了 Vue 插件的 TypeScript 服务器，即转发 tsserver 命令的目标。
pub(super) fn hosts_plugin(key: &ServerKey) -> bool {
    key.options
        .as_deref()
        .is_some_and(|options| options.contains(PLUGIN))
}

/// 返回与 Vue 服务器 `vue`（已解析的程序）配合的 TypeScript 服务器：内置的
/// `typescript-language-server`，以 `root` 为根目录并加载 Vue 插件。
///
/// TypeScript 7 的原生服务器不能加载插件，不作为配合的服务器：此时 Vue 服务器的 tsserver 命令
/// 没有转发目标，由 [`Hub`](super::Hub) 立即以空结果回复。会在 `PATH` 中查找程序并访问磁盘，
/// 应在后台线程调用。
///
/// # Errors
///
/// 找不到 TypeScript 服务器或 Vue 插件，或项目 TypeScript 版本与插件不兼容时返回原因，
/// 按当前界面语言写出。
pub(super) fn companion(
    shell: &Shell,
    root: &Path,
    vue: &Path,
    settings: &super::configured::Servers,
    project: Option<&super::configured::ProjectServers>,
) -> Result<ServerKey, String> {
    let typescript7 = || t!("lsp-vue-typescript-7").to_owned();
    let (program, args) =
        (shell.lsp_program("typescript", root, None, &[])).map_err(|error| match error.kind() {
            ErrorKind::Unsupported => typescript7(),
            _ => t!("lsp-vue-typescript-missing").to_owned(),
        })?;
    if preset("typescript", None, &program).is_none() {
        let native = program.file_stem() == Some(winc_lsp::TYPESCRIPT_NATIVE.as_ref());
        return Err(match native {
            true => typescript7(),
            false => t!("lsp-vue-typescript-missing").to_owned(),
        });
    }
    let mut key = ServerKey {
        root: root.to_path_buf(),
        program,
        args: args.into_iter().map(Into::into).collect(),
        options: None,
        user_options: None,
        overrides: Vec::new(),
        plugin_env: false,
        project: None,
        env: Vec::new(),
    }
    .configured(settings, project);
    let options = plugin_options(root, vue, !has_custom_tsserver_path(&key))?;
    key.options = Some(options);
    Ok(key)
}

/// 为 Vue 项目中脚本文档的 TypeScript 服务器 `key` 加上 Vue 插件，使其与 `.vue` 文档共用同一个
/// 进程；不是 Vue 项目、找不到 Vue 服务器或插件，或项目 TypeScript 版本与插件不兼容时原样返回，
/// 避免插件在旧版 TypeScript 中崩溃导致普通 `.ts` 文件悬停等语义功能静默失效。
///
/// 是否为 Vue 项目按根目录的 `package.json` 是否依赖 `vue` 判断。会访问磁盘，应在后台线程调用。
pub(super) fn with_plugin(shell: &Shell, mut key: ServerKey) -> ServerKey {
    if key.options.is_some() || !depends_on_vue(&key.root) {
        return key;
    }
    let vue = shell.lsp_program("vue", &key.root, None, &[]).ok();
    let check_ts = !has_custom_tsserver_path(&key);
    let options = vue.and_then(|(program, _)| plugin_options(&key.root, &program, check_ts).ok());
    key.options = options;
    key
}

/// 返回加载 Vue 插件的初始化选项（JSON 原文）。插件随 `@vue/language-server` 安装，从 Vue 服务器
/// 程序 `vue`（根目录 `root` 所在主机上的路径）的位置找到该包；选项中的位置同样是那台主机上的。
///
/// `check_ts` 为真时检查项目 `node_modules/typescript` 版本是否满足插件最低要求。
///
/// # Errors
///
/// 找不到 `@vue/language-server` 包或项目 TypeScript 版本过旧时返回原因。
fn plugin_options(root: &Path, vue: &Path, check_ts: bool) -> Result<String, String> {
    let program = winc_editor::shell::lsp_local_path(root, vue);
    let package = language_server_package(&program).ok_or_else(|| t!("lsp-vue-plugin-missing"))?;
    if check_ts && let Some((found, required)) = incompatible_typescript(root, &package) {
        return Err(t!(
            "lsp-vue-typescript-old",
            required = required,
            found = found
        ));
    }
    let location = winc_editor::shell::lsp_native_path(&package);
    let location = winc_config::Json::String(location).compact();
    Ok(format!(
        r#"{{"plugins":[{{"name":"{PLUGIN}","location":{location},"languages":["vue"]}}]}}"#
    ))
}

/// 返回程序 `vue` 所属的 `@vue/language-server` 包目录。
///
/// 依次检查：程序解析符号链接后所在的包（npm 在 Unix 上把程序链接到包内）；程序目录下的
/// `node_modules`（npm 在 Windows 上放置启动脚本的方式）；程序上级目录的 `lib/node_modules`。
fn language_server_package(vue: &Path) -> Option<PathBuf> {
    let package = |dir: &Path| winc_backend::fs::is_file(dir.join("package.json"));
    let nested = Path::new("node_modules/@vue/language-server");
    let linked = winc_config::files::canonicalize(vue).ok().and_then(|real| {
        let found = real
            .ancestors()
            .find(|dir| dir.ends_with("@vue/language-server"));
        found.map(Path::to_path_buf)
    });
    let beside = vue.parent().map(|bin| bin.join(nested));
    let prefix =
        (vue.parent().and_then(Path::parent)).map(|prefix| prefix.join("lib").join(nested));
    [linked, beside, prefix]
        .into_iter()
        .flatten()
        .find(|dir| package(dir))
}

/// 用户或项目初始化选项中是否已显式指定 `tsserver.path`（覆盖项目自带的 TypeScript）。
fn has_custom_tsserver_path(key: &ServerKey) -> bool {
    key.user_options
        .as_deref()
        .and_then(winc_config::Json::parse)
        .and_then(|json| {
            json.get("tsserver")?
                .get("path")?
                .as_str()
                .map(|path| !path.trim().is_empty())
        })
        .unwrap_or(false)
}

/// 项目 `node_modules/typescript`（含 monorepo 向上提升）版本低于 `@vue/language-server` 要求时，
/// 返回 `(当前版本, 最低版本)`。
fn incompatible_typescript(root: &Path, package: &Path) -> Option<(String, String)> {
    let required = vue_required_typescript(package)?;
    let remote = winc_backend::is_remote(root);
    let found = root
        .ancestors()
        .take_while(|dir| !remote || winc_backend::is_remote(dir))
        .find_map(|dir| {
            read_manifest(&dir.join("node_modules/typescript/package.json"))?
                .get("version")?
                .as_str()
                .map(str::to_owned)
        })?;
    let parsed = parse_major_minor(&found)?;
    (parsed < required).then(|| (found, format!("{}.{}", required.0, required.1)))
}

/// 返回 `@vue/language-server` 包要求的最低 TypeScript `(major, minor)` 版本。
fn vue_required_typescript(package: &Path) -> Option<(u32, u32)> {
    let manifest = read_manifest(&package.join("package.json"))?;
    if let Some(spec) = manifest
        .get("peerDependencies")
        .and_then(|deps| deps.get("typescript"))
        .and_then(winc_config::Json::as_str)
        && let Some(version) = parse_major_minor(spec)
    {
        return Some(version);
    }
    let version = manifest.get("version")?.as_str()?;
    let (major, _) = parse_major_minor(version)?;
    (major >= 2).then_some((5, 0))
}

/// 从版本号或范围字符串（如 `"4.7.4"`、`">=5.0.0"`、`^5.0`）中提取首个 `major.minor`。
fn parse_major_minor(text: &str) -> Option<(u32, u32)> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let mut parts = text[start..].split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor_str: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let minor: u32 = minor_str.parse().ok()?;
    Some((major, minor))
}

/// 读取并解析不超过 [`MANIFEST_LIMIT`] 的 JSON 清单文件。
fn read_manifest(path: &Path) -> Option<winc_config::Json> {
    let small = winc_backend::fs::metadata(path).is_ok_and(|meta| meta.len <= MANIFEST_LIMIT);
    let text = small
        .then(|| winc_backend::fs::read_to_string(path).ok())
        .flatten()?;
    winc_config::Json::parse(&text)
}

/// 根目录 `root` 的 `package.json` 是否在依赖中列出 `vue`。
fn depends_on_vue(root: &Path) -> bool {
    let Some(manifest) = read_manifest(&root.join("package.json")) else {
        return false;
    };
    ["dependencies", "devDependencies", "peerDependencies"]
        .into_iter()
        .filter_map(|field| manifest.get(field)?.as_object())
        .any(|deps| deps.contains_key("vue"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_project_typescript_is_rejected_for_vue_plugin_unless_tsserver_path_overridden() {
        let dir = std::env::temp_dir().join(format!("winc-vue-ts-compat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ts_pkg = dir.join("node_modules/typescript");
        let vue_pkg = dir.join("vue-ls");
        std::fs::create_dir_all(&ts_pkg).unwrap();
        std::fs::create_dir_all(&vue_pkg).unwrap();
        std::fs::write(vue_pkg.join("package.json"), r#"{"version":"3.4.4"}"#).unwrap();

        std::fs::write(ts_pkg.join("package.json"), r#"{"version":"4.7.4"}"#).unwrap();
        assert_eq!(
            incompatible_typescript(&dir, &vue_pkg),
            Some(("4.7.4".into(), "5.0".into()))
        );
        // monorepo 子包下可向上找到提升到根目录的 node_modules/typescript。
        let sub = dir.join("packages/web");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(
            incompatible_typescript(&sub, &vue_pkg),
            Some(("4.7.4".into(), "5.0".into()))
        );

        std::fs::write(ts_pkg.join("package.json"), r#"{"version":"5.9.3"}"#).unwrap();
        assert_eq!(incompatible_typescript(&dir, &vue_pkg), None);

        let mut key = ServerKey {
            root: dir.clone(),
            program: PathBuf::from("typescript-language-server"),
            args: Vec::new(),
            options: None,
            user_options: None,
            overrides: Vec::new(),
            plugin_env: false,
            project: None,
            env: Vec::new(),
        };
        assert!(!has_custom_tsserver_path(&key));
        key.user_options = Some(r#"{"tsserver":{"path":"/opt/ts5/tsserver.js"}}"#.into());
        assert!(has_custom_tsserver_path(&key));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
