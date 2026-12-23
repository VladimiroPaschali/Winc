//! 代码插件发来的页面内容：按上限截取，只写入发出消息的插件自己的页面。

use super::*;
use crate::app::plugins::pages::{NodeKind, PageEvent, PageState};

fn render(page: &str, nodes: Vec<Json>) -> String {
    let params = Json::object([("page", text(page)), ("nodes", Json::Array(nodes))]);
    notification("winc/render", params)
}

/// 内容中无效的节点被略去，节点数和文字长度受上限约束，按钮标识超过 128 个字符的按钮被略去。
/// 内容只写入发出消息的插件的同名页面，另一个插件的同名页面不受影响，格式错误的消息不改变
/// 任何页面。
#[test]
fn render_messages_fill_only_the_senders_page_and_obey_the_caps() {
    let dir = sample_folder("settings-plugin-code-render");
    let mut app = app_with(&dir, false);
    app.config.plugins_enabled = Some(true);
    app.receive_plugins(Some(Arc::new(PluginCatalog::load(
        dir.join("plugins"),
        &[],
        || true,
    ))));
    let (mine, _) = app.open_plugin_page("acme.a", "main", "A").unwrap();
    let (other, _) = app.open_plugin_page("acme.b", "main", "B").unwrap();
    let (second, _) = app.open_plugin_page("acme.a", "second", "A2").unwrap();

    let long_id = "x".repeat(129);
    let edge_id = "y".repeat(128);
    let mut nodes = vec![
        node("video", &[("text", text("unknown"))]),
        node(
            "button",
            &[("id", text(&long_id)), ("text", text("too long"))],
        ),
        node("button", &[("text", text("no id"))]),
        node("heading", &[]),
        node(
            "button",
            &[("id", text(&edge_id)), ("primary", Json::Bool(true))],
        ),
    ];
    nodes.push(node("text", &[("text", text(&"字".repeat(100_100)))]));
    nodes.extend((0..4200).map(|_| node("text", &[("text", text("x"))])));
    app.code_message("acme.a", &render("main", nodes));

    let state = |app: &App, doc| app.plugin_page(doc).unwrap().state.clone();
    let PageState::Ready(content) = state(&app, mine) else {
        panic!("the page must receive the content");
    };
    let content = &content.roots;
    assert_eq!(content.len(), 4096);
    assert_eq!(content[0].id.as_deref(), Some(edge_id.as_str()));
    assert_eq!(
        content[0].kind,
        NodeKind::Button {
            text: edge_id,
            icon: None,
            compact: false,
            primary: true,
            disabled: false,
            tooltip: None,
        }
    );
    assert!(matches!(&content[1].kind, NodeKind::Text(text) if text.chars().count() == 100_000));
    assert!(
        content
            .iter()
            .skip(2)
            .all(|node| matches!(&node.kind, NodeKind::Text(text) if text == "x"))
    );
    let content = state(&app, mine);
    assert_eq!(state(&app, other), PageState::Starting);
    assert_eq!(state(&app, second), PageState::Starting);

    for body in [
        "not json".to_owned(),
        "[]".to_owned(),
        r#"{"jsonrpc":"2.0","method":"winc/render","params":{"page":1,"nodes":[]}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","method":"winc/render","params":{"page":"main"}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":7,"method":"winc/render","params":{}}"#.to_owned(),
    ] {
        app.code_message("acme.a", &body);
    }
    assert_eq!(state(&app, mine), content);
    assert_eq!(state(&app, other), PageState::Starting);
    delete_for_test(&dir).unwrap();
}

/// `winc/openFile` 没有近期的用户操作时被忽略并写入记录，操作之后只生效一次。
#[test]
fn open_file_needs_a_fresh_interaction_and_is_used_once() {
    let dir = sample_folder("settings-plugin-code-open-file");
    let mut app = app_with(&dir, false);
    app.config.plugins_enabled = Some(true);
    app.receive_plugins(Some(Arc::new(PluginCatalog::load(
        dir.join("plugins"),
        &[],
        || true,
    ))));
    app.code_fake_start("acme.a", "python3 main.py");
    app.code_fake_grants("acme.a", &[winc_config::plugin::Permission::AllFiles]);
    let open = |name: &str| {
        let path = Json::String(dir.join(name).to_string_lossy().into_owned());
        let params = Json::object([("path", path)]);
        let message = Json::object([
            ("jsonrpc", text("2.0")),
            ("method", text("winc/openFile")),
            ("params", params),
        ]);
        message.compact()
    };
    let active = |app: &App| {
        let doc = app.editor.active();
        doc.and_then(|doc| doc.path.as_ref()?.file_name()?.to_str().map(str::to_owned))
    };

    app.code_message("acme.a", &open("short.rs"));
    assert_ne!(active(&app).as_deref(), Some("short.rs"));
    let log = app.plugin_runtime.command_runs.logs.text("acme.a").unwrap();
    assert!(log.contains("winc/openFile"), "{log}");

    app.plugin_page_event("acme.a", "main", PageEvent::Click("go".into()));
    app.code_message("acme.a", &open("short.rs"));
    assert_eq!(active(&app).as_deref(), Some("short.rs"));
    app.code_message("acme.a", &open("a.txt"));
    assert_eq!(active(&app).as_deref(), Some("short.rs"));
    delete_for_test(&dir).unwrap();
}

/// 返回 `winc/applyEdit` 的一处修改：第 `line` 行第 `from` 到第 `to` 列换成 `inserted`。
fn edit(line: f64, from: f64, to: f64, inserted: &str) -> Json {
    let at = |column| {
        Json::object([
            ("line", Json::Number(line)),
            ("column", Json::Number(column)),
        ])
    };
    Json::object([
        ("start", at(from)),
        ("end", at(to)),
        ("text", text(inserted)),
    ])
}

/// 返回插件 `acme.a` 最近收到的一条消息。
fn last_reply(app: &mut App) -> Json {
    let sent = app.code_fake_sent("acme.a");
    Json::parse(sent.last().expect("the plugin must receive a reply")).unwrap()
}

/// 打开 `short.rs` 并登记插件 `acme.a` 已启动，返回插件用 `winc/getEditor` 读到的文档标识和
/// 版本号。
fn editor_with_plugin(dir: &Path) -> (App, Json, f64) {
    let mut app = app_with(dir, false);
    app.config.plugins_enabled = Some(true);
    app.receive_plugins(Some(Arc::new(PluginCatalog::load(
        dir.join("plugins"),
        &[],
        || true,
    ))));
    app.code_fake_grants("acme.a", &[winc_config::plugin::Permission::AllFiles]);
    app.open_path(&dir.join("short.rs"));
    app.code_fake_start("acme.a", "python3 main.py");
    app.code_message(
        "acme.a",
        &request(text("read"), "winc/getEditor", Json::Null),
    );
    let reply = last_reply(&mut app);
    assert_eq!(reply.get("id"), Some(&text("read")));
    let result = reply.get("result").unwrap();
    assert_eq!(result.get("name"), Some(&text("short.rs")));
    assert_eq!(
        result.get("text"),
        Some(&text("fn main() {\n    println!(\"hello\");\n}\n"))
    );
    let document = result.get("document").unwrap().clone();
    let revision = result.get("revision").and_then(Json::as_number).unwrap();
    (app, document, revision)
}

/// 返回当前文档的全文。
fn whole_text(app: &App) -> String {
    let doc = app.editor.active().unwrap();
    doc.text().rope().unwrap().to_string()
}

/// `winc/applyEdit` 的版本号与插件读到的不符时被拒绝，文本不变。用户操作之后按读到的版本号
/// 发来的两处修改（顺序与位置相反）一起应用，主光标停在后一处插入的文字末尾，一次撤销恢复原文。
#[test]
fn apply_edit_checks_the_revision_and_is_one_undo_step() {
    let dir = sample_folder("settings-plugin-code-apply-edit");
    let (mut app, document, revision) = editor_with_plugin(&dir);
    let original = whole_text(&app);
    let edits = Json::Array(vec![
        edit(2.0, 5.0, 13.0, "print!"),
        edit(1.0, 4.0, 8.0, "start"),
    ]);
    let apply = |revision: f64, edits: &Json| {
        let params = Json::object([
            ("document", document.clone()),
            ("revision", Json::Number(revision)),
            ("edits", edits.clone()),
        ]);
        request(Json::Number(9.0), "winc/applyEdit", params)
    };
    app.plugin_page_event("acme.a", "main", PageEvent::Click("go".into()));

    app.code_message("acme.a", &apply(revision + 1.0, &edits));
    let reply = last_reply(&mut app);
    assert_eq!(reply.get("id"), Some(&Json::Number(9.0)));
    let code = reply.get("error").and_then(|e| e.get("code")?.as_number());
    assert_eq!(code, Some(-32002.0));
    assert_eq!(whole_text(&app), original);

    // 等值替换和空插入不移动选区、不消耗本次操作的编辑授权。
    let selection = app.editor.active().unwrap().selection;
    let same = Json::Array(vec![edit(1.0, 4.0, 8.0, "main"), edit(2.0, 1.0, 1.0, "")]);
    app.code_message("acme.a", &apply(revision, &same));
    assert_eq!(
        last_reply(&mut app)
            .get("result")
            .and_then(|r| r.get("applied")),
        Some(&Json::Bool(true))
    );
    let doc = app.editor.active().unwrap();
    assert!(!doc.is_dirty());
    assert_eq!(doc.selection, selection);
    assert_eq!(doc.revision as f64, revision);

    app.code_message("acme.a", &apply(revision, &edits));
    let reply = last_reply(&mut app);
    let applied = reply.get("result").and_then(|r| r.get("applied"));
    assert_eq!(applied, Some(&Json::Bool(true)), "{reply:?}");
    assert_eq!(
        whole_text(&app),
        "fn start() {\n    print!(\"hello\");\n}\n"
    );
    assert_eq!(app.editor.active().unwrap().selection, Selection::point(23));
    assert!(app.editor.active().unwrap().is_dirty());

    app.run(winc_editor::Command::Undo);
    assert_eq!(whole_text(&app), original);
    assert!(!app.editor.active().unwrap().is_dirty());
    delete_for_test(&dir).unwrap();
}

/// 关闭时补入的行尾换行须在保存和关闭通知之前同步。
#[test]
fn followed_document_syncs_final_newline_before_save_and_close() {
    use crate::app::SaveChoice;
    use std::time::Instant;
    let dir = sample_folder("plugin-save-close");
    let mut app = app_with(&dir, false);
    app.config.plugins_enabled = Some(true);
    app.config.files_insert_final_newline = Some(true);
    app.receive_plugins(Some(Arc::new(PluginCatalog::load(
        dir.join("plugins"),
        &[],
        || true,
    ))));
    app.code_fake_documents("acme.a", &["rust"]);
    app.code_fake_start("acme.a", "test");
    for first_save in [false, true] {
        let path = dir.join("tail.rs");
        if first_save {
            app.new_file_with_text("// 行".to_owned(), Some(winc_syntax::detect("tail.rs")));
        } else {
            winc_backend::fs::write(&path, b"// ").unwrap();
            app.open_path(&path);
            app.run(Command::Insert("行".into()));
        }
        let id = app.editor.active().unwrap().id;
        app.code_tick(Instant::now());
        assert!(
            app.code_fake_sent("acme.a")
                .iter()
                .any(|body| body.contains("winc/documentOpened"))
        );
        app.close_tab(app.editor.active.unwrap());
        app.answer_save_prompt(SaveChoice::Save);
        if first_save {
            app.on_picked(crate::app::Pick::SaveAs(id), Some(dir.join("first.rs")));
        }
        app.code_tick(Instant::now());
        let sent: Vec<_> = app
            .code_fake_sent("acme.a")
            .into_iter()
            .filter(|s| s.contains("winc/document"))
            .collect();
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert!(sent[0].contains("winc/documentChanged") && sent[0].contains("\\n"));
        assert!(sent[1].contains("winc/documentSaved"));
        assert!(sent[2].contains("winc/documentClosed"));
        let revision = |s: &str| {
            Json::parse(s)
                .unwrap()
                .get("params")
                .unwrap()
                .get("revision")
                .unwrap()
                .clone()
        };
        assert_eq!(revision(&sent[0]), revision(&sent[1]));
    }

    let mut ids = Vec::new();
    for name in ["one.rs", "two.rs", "three.rs"] {
        let path = dir.join(name);
        winc_backend::fs::write(&path, format!("{}// 尾", "// 文本\n".repeat(24)).as_bytes())
            .unwrap();
        app.open_path(&path);
        app.run(Command::Insert("行".into()));
        ids.push(app.editor.active().unwrap().id);
    }
    app.code_tick(Instant::now());
    app.code_fake_sent("acme.a");
    app.close_tabs(ids.clone());
    app.answer_save_prompt(SaveChoice::Save);
    app.code_tick(Instant::now());
    let sent = app.code_fake_sent("acme.a");
    for id in ids {
        let messages: Vec<_> = sent
            .iter()
            .filter_map(|body| Json::parse(body))
            .filter(|msg| {
                msg.get("params").and_then(|p| p.get("document"))
                    == Some(&Json::Number(id.0 as f64))
            })
            .collect();
        let methods: Vec<_> = messages
            .iter()
            .filter_map(|m| m.get("method")?.as_str())
            .collect();
        assert_eq!(
            methods,
            [
                "winc/documentChanged",
                "winc/documentSaved",
                "winc/documentClosed"
            ]
        );
        assert!(messages[0].get("params").unwrap().get("changes").is_some());
    }
    delete_for_test(&dir).unwrap();
}

/// 文件号随原子保存改变。关闭后仍须按保存顺序投递每个已订阅版本的正文。
#[test]
fn workspace_subscription_follows_consecutive_saves() {
    use std::time::{Duration, Instant};
    let dir = sample_folder("plugin-consecutive-saves");
    let (mut app, _, _) = editor_with_plugin(&dir);
    app.code_fake_documents("acme.a", &["rust"]);
    app.code_fake_grants("acme.a", &[winc_config::plugin::Permission::WorkspaceFiles]);
    let through = |app: &mut App, last: &str| {
        let until = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        loop {
            app.code_tick(Instant::now());
            for body in app.code_fake_sent("acme.a") {
                let message = Json::parse(&body).unwrap();
                let Some(method) = message.get("method").and_then(Json::as_str) else {
                    continue;
                };
                if let Some(name) = method.strip_prefix("winc/document") {
                    let version = message
                        .get("params")
                        .unwrap()
                        .get("revision")
                        .and_then(Json::as_number);
                    events.push((name.to_owned(), version));
                    if name == last {
                        return events;
                    }
                }
            }
            assert!(Instant::now() < until, "{events:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    through(&mut app, "Opened");
    let mut expected = Vec::new();
    for value in ["x", "y"] {
        app.run(Command::Insert(value.into()));
        app.save_active();
        app.wait_for_saves();
        let version = Some(app.editor.active().unwrap().revision as f64);
        expected.extend([
            ("Changed".to_owned(), version),
            ("Saved".to_owned(), version),
        ]);
    }
    app.close_tab(app.editor.active.unwrap());
    expected.push(("Closed".to_owned(), None));
    assert_eq!(through(&mut app, "Closed"), expected);
    delete_for_test(&dir).unwrap();
}

/// 插件打开页面不会更新操作许可，切换标签也不会改变编辑许可的目标。
#[test]
fn page_navigation_cannot_renew_or_redirect_grants() {
    let dir = sample_folder("settings-plugin-grant-origin");
    let (mut app, document, revision) = editor_with_plugin(&dir);
    app.code_fake_file_page("acme.a", "outline", &["*.txt"]);
    let open = |name: &str| {
        let params = Json::object([("path", text(name))]);
        Json::object([
            ("jsonrpc", text("2.0")),
            ("method", text("winc/openFile")),
            ("params", params),
        ])
        .compact()
    };
    app.code_interacted("acme.a");
    app.code_message("acme.a", &open("a.txt"));
    let page = app.editor.active().unwrap().id;
    assert!(app.plugin_page(page).is_some());
    app.code_message("acme.a", &open("short.rs"));
    assert_eq!(app.editor.active().unwrap().id, page);
    app.open_text_path(&dir.join("a.txt"));
    let other = app.editor.active().unwrap();
    let apply = |document: Json, revision| {
        let params = Json::object([
            ("document", document),
            ("revision", Json::Number(revision)),
            ("edits", Json::Array(vec![edit(1.0, 1.0, 1.0, "x")])),
        ]);
        request(text("edit"), "winc/applyEdit", params)
    };
    let wrong = apply(Json::Number(other.id.0 as f64), other.revision as f64);
    app.code_message("acme.a", &wrong);
    assert_eq!(
        last_reply(&mut app).get("error").unwrap().get("code"),
        Some(&Json::Number(-32004.0))
    );
    app.code_message("acme.a", &apply(document, revision));
    assert!(last_reply(&mut app).get("result").is_some());
    delete_for_test(&dir).unwrap();
}

/// `winc/applyEdit` 在 CRLF 文档中统一插入 CRLF；无近期用户操作时 `winc/showPick` 和
/// `winc/showDiff` 均统一返回 `-32004`。
#[test]
fn apply_edit_normalizes_crlf_and_interaction_errors_use_32004() {
    let dir = sample_folder("settings-plugin-crlf-and-32004");
    winc_backend::fs::write(dir.join("crlf.txt"), b"one\r\ntwo\r\n").unwrap();
    let mut app = app_with_plugin(&dir);
    app.code_fake_grants("acme.a", &[winc_config::plugin::Permission::AllFiles]);
    app.open_path(&dir.join("crlf.txt"));
    let pick = Json::object([
        ("title", text("Pick")),
        (
            "items",
            Json::Array(vec![Json::object([("label", text("a"))])]),
        ),
    ]);
    app.code_message("acme.a", &request(text("pick"), "winc/showPick", pick));
    assert_eq!(
        last_reply(&mut app)
            .get("error")
            .and_then(|e| e.get("code")),
        Some(&Json::Number(-32004.0))
    );

    let diff = Json::object([
        (
            "left",
            Json::object([("title", text("L")), ("text", text("a"))]),
        ),
        (
            "right",
            Json::object([("title", text("R")), ("text", text("b"))]),
        ),
    ]);
    app.code_message("acme.a", &request(text("diff"), "winc/showDiff", diff));
    assert_eq!(
        last_reply(&mut app)
            .get("error")
            .and_then(|e| e.get("code")),
        Some(&Json::Number(-32004.0))
    );

    let doc = app.editor.active().unwrap();
    assert_eq!(doc.line_ending, winc_core::LineEnding::CrLf);
    let (id, rev) = (doc.id.0 as f64, doc.revision as f64);
    let no_grant_edit = Json::object([
        ("document", Json::Number(id)),
        ("revision", Json::Number(rev)),
        ("edits", Json::Array(vec![edit(1.0, 1.0, 1.0, "x")])),
    ]);
    app.code_message(
        "acme.a",
        &request(text("no-grant"), "winc/applyEdit", no_grant_edit),
    );
    assert_eq!(
        last_reply(&mut app)
            .get("error")
            .and_then(|e| e.get("code")),
        Some(&Json::Number(-32004.0))
    );
    let (id, rev) = (Json::Number(id), Json::Number(rev));
    app.code_interacted("acme.a");
    let params = Json::object([
        ("document", id),
        ("revision", rev),
        ("edits", Json::Array(vec![edit(1.0, 4.0, 4.0, "\nmid")])),
    ]);
    app.code_message("acme.a", &request(text("crlf"), "winc/applyEdit", params));
    let reply = last_reply(&mut app);
    assert!(reply.get("result").is_some(), "{}", reply.compact());
    assert_eq!(whole_text(&app), "one\r\nmid\r\ntwo\r\n");
    delete_for_test(&dir).unwrap();
}
