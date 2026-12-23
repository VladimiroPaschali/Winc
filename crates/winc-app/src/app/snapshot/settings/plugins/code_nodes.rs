//! 页面更新、输入框替换和关闭时的编辑投递。

use super::*;
use crate::app::plugins::page_input::HitKind;
use crate::app::plugins::pages::PageState;

fn page_app(name: &str) -> (App, std::path::PathBuf) {
    let dir = sample_folder(name);
    let mut app = plugin_app(&dir, &dir.join("plugins"));
    app.open_plugin_page("acme.a", "main", "A").unwrap();
    app.code_fake_start("acme.a", "python3 main.py");
    (app, dir)
}

fn render_nodes(app: &mut App, nodes: Vec<Json>) {
    let params = Json::object([("page", text("main")), ("nodes", Json::Array(nodes))]);
    app.code_message("acme.a", &notification("winc/render", params));
}

fn update_node(app: &mut App, id: &str, replacement: Json) {
    let params = Json::object([
        ("page", text("main")),
        ("id", text(id)),
        ("node", replacement),
    ]);
    app.code_message("acme.a", &notification("winc/update", params));
}

fn sent_messages(app: &mut App) -> Vec<Json> {
    app.code_fake_sent("acme.a")
        .into_iter()
        .filter_map(|s| Json::parse(&s))
        .collect()
}

/// 超出输入框数或节点数的替换保留原树及尚未送出的文字。
#[test]
fn page_update_rejects_truncated_children_atomically() {
    let (mut app, dir) = page_app("plugin-page-atomic");
    let doc = app.editor.active().unwrap().id;
    render_nodes(&mut app, vec![node("input", &[("id", text("old"))])]);
    let page = app.plugin_page_mut(doc).unwrap();
    page.inputs[0].field.set_text("local");
    page.inputs[0].changed = true;
    let PageState::Ready(before) = page.state.clone() else {
        panic!()
    };
    let fields = (0..65)
        .map(|i| node("input", &[("id", text(&i.to_string()))]))
        .collect();
    for children in [fields, vec![node("text", &[("text", text("line"))]); 4096]] {
        update_node(
            &mut app,
            "old",
            node("box", &[("children", Json::Array(children))]),
        );
        let page = app.plugin_page(doc).unwrap();
        let PageState::Ready(after) = &page.state else {
            panic!()
        };
        assert!(Arc::ptr_eq(&before, after));
        assert_eq!(page.inputs[0].field.text(), "local");
        assert!(page.inputs[0].changed);
    }
    delete_for_test(&dir).unwrap();
}

/// 关闭前按顺序发送最后的输入、合并后的取值和关闭事件，下一帧不再重复发送。
#[test]
fn page_close_delivers_pending_edits_once_in_order() {
    let (mut app, dir) = page_app("plugin-page-close");
    let doc = app.editor.active().unwrap().id;
    render_nodes(
        &mut app,
        vec![
            node("input", &[("id", text("body"))]),
            node(
                "checkbox",
                &[("id", text("checked")), ("value", Json::Bool(false))],
            ),
        ],
    );
    paint(&mut app);
    app.code_fake_sent("acme.a");
    let toggle = app
        .hits
        .plugin_page
        .iter()
        .position(|(_, h)| h.kind == HitKind::Toggle)
        .unwrap();
    for _ in 0..3 {
        app.click_page_button(toggle);
    }
    let input = &mut app.plugin_page_mut(doc).unwrap().inputs[0];
    input.field.set_text("last");
    input.changed = true;
    app.forget_plugin_page(doc);
    let messages = sent_messages(&mut app);
    let methods: Vec<_> = messages
        .iter()
        .map(|m| m.get("method").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(methods, ["winc/input", "winc/change", "winc/pageClosed"]);
    assert_eq!(
        messages[0].get("params").unwrap().get("value"),
        Some(&text("last"))
    );
    assert_eq!(
        messages[1].get("params").unwrap().get("value"),
        Some(&Json::Bool(true))
    );
    app.flush_page_inputs();
    assert!(app.code_fake_sent("acme.a").is_empty());
    delete_for_test(&dir).unwrap();
}

/// 输入框与代码框沿用替换目标的标识，不得覆盖同名的兄弟输入框。
#[test]
fn replacement_inputs_cannot_take_a_siblings_edits() {
    let (mut app, dir) = page_app("plugin-page-inherited-input");
    let doc = app.editor.active().unwrap().id;
    render_nodes(
        &mut app,
        vec![
            node("button", &[("id", text("a"))]),
            node("input", &[("id", text("b")), ("value", text("kept"))]),
        ],
    );
    for replacement in [
        node("input", &[("id", text("b")), ("value", text("first"))]),
        node(
            "code",
            &[
                ("id", text("b")),
                ("editable", Json::Bool(true)),
                ("text", text("second")),
            ],
        ),
    ] {
        update_node(&mut app, "a", replacement);
        let page = app.plugin_page(doc).unwrap();
        assert_eq!(page.inputs.len(), 2);
        assert_eq!(
            page.inputs
                .iter()
                .find(|f| f.id == "b")
                .unwrap()
                .field
                .text(),
            "kept"
        );
    }
    let page = app.plugin_page(doc).unwrap();
    let code = page.inputs.iter().find(|f| f.id == "a").unwrap();
    assert!(code.language.is_some());
    assert_eq!(code.field.text(), "second");
    delete_for_test(&dir).unwrap();
}

/// submit 为 enter 的多行输入框中回车提交、Shift+回车换行，输入法组字时回车不提交。
#[test]
fn enter_submits_a_multiline_input_unless_composing() {
    use winit::keyboard::{Key, ModifiersState, NamedKey};
    let (mut app, dir) = page_app("plugin-page-enter-submit");
    let doc = app.editor.active().unwrap().id;
    let enter = Key::Named(NamedKey::Enter);
    let press = |app: &mut App, submit: Option<&str>, modifiers, composing: bool| {
        let mut fields = vec![("id", text("msg")), ("multiline", Json::Bool(true))];
        fields.extend(submit.map(|mode| ("submit", text(mode))));
        render_nodes(app, vec![node("input", &fields)]);
        paint(app);
        app.focus_page_field(doc, "msg".into());
        app.focused_page_field().unwrap().field.set_text("");
        app.code_fake_sent("acme.a");
        app.pointer.modifiers = modifiers;
        app.ime.field_preedit = if composing {
            "ni".into()
        } else {
            String::new()
        };
        assert!(app.page_field_key(&enter, false));
        let sent = app.code_fake_sent("acme.a");
        let submits = sent.iter().filter(|s| s.contains("winc/submit")).count();
        (
            submits,
            app.focused_page_field().unwrap().field.text().to_owned(),
        )
    };
    let (none, shift) = (ModifiersState::empty(), ModifiersState::SHIFT);
    assert_eq!(
        press(&mut app, Some("enter"), none, false),
        (1, String::new())
    );
    assert_eq!(
        press(&mut app, Some("enter"), shift, false),
        (0, "\n".into())
    );
    assert_eq!(
        press(&mut app, Some("enter"), none, true),
        (0, String::new())
    );
    assert_eq!(press(&mut app, None, none, false), (0, "\n".into()));
    for input in [
        node("input", &[("id", text("msg"))]),
        node(
            "code",
            &[
                ("id", text("msg")),
                ("editable", Json::Bool(true)),
                ("text", text("")),
            ],
        ),
    ] {
        render_nodes(&mut app, vec![input]);
        app.focus_page_field(doc, "msg".into());
        app.code_fake_sent("acme.a");
        let before = app.focused_page_field().unwrap().field.snapshot();
        app.ime.field_preedit = "ni".into();
        assert!(app.page_field_key(&enter, false));
        assert_eq!(
            app.focused_page_field().unwrap().field.text(),
            before.as_str()
        );
        assert!(
            !app.code_fake_sent("acme.a")
                .iter()
                .any(|s| s.contains("winc/submit"))
        );
        app.ime.field_preedit.clear();
    }
    delete_for_test(&dir).unwrap();
}

/// 声明的按键发给插件而不执行默认动作，未声明的按键不变，组字时从不捕获，声明的回车优先于
/// 回车提交。
#[test]
fn declared_input_keys_go_to_the_plugin() {
    use winit::keyboard::{Key, ModifiersState, NamedKey};
    let (mut app, dir) = page_app("plugin-page-input-keys");
    let doc = app.editor.active().unwrap().id;
    let input = |keys: &[&str]| {
        let keys = keys.iter().map(|k| text(k)).collect();
        node(
            "input",
            &[
                ("id", text("msg")),
                ("multiline", Json::Bool(true)),
                ("submit", text("enter")),
                ("keys", Json::Array(keys)),
            ],
        )
    };
    render_nodes(&mut app, vec![input(&["up", "enter", "shift+tab"])]);
    paint(&mut app);
    app.focus_page_field(doc, "msg".into());
    let field = &mut app.focused_page_field().unwrap().field;
    field.set_text("one\ntwo");
    field.set_caret(7, false);
    let press = |app: &mut App, key: NamedKey, shift: bool, composing: bool| {
        app.code_fake_sent("acme.a");
        app.pointer.modifiers = if shift {
            ModifiersState::SHIFT
        } else {
            ModifiersState::empty()
        };
        app.ime.field_preedit = if composing {
            "ni".into()
        } else {
            String::new()
        };
        assert!(
            app.page_field_key(&Key::Named(key), false) || composing || key == NamedKey::ArrowDown
        );
        sent_messages(app)
            .into_iter()
            .inspect(|m| assert_ne!(m.get("method"), Some(&text("winc/submit"))))
            .filter(|m| m.get("method").and_then(Json::as_str) == Some("winc/key"))
            .filter_map(|m| m.get("params")?.get("key")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    assert_eq!(press(&mut app, NamedKey::ArrowUp, false, false), ["up"]);
    assert_eq!(press(&mut app, NamedKey::Enter, false, false), ["enter"]);
    assert_eq!(press(&mut app, NamedKey::Tab, true, false), ["shift+tab"]);
    assert!(press(&mut app, NamedKey::ArrowUp, false, true).is_empty());
    assert!(press(&mut app, NamedKey::ArrowDown, false, false).is_empty());
    assert!(press(&mut app, NamedKey::Enter, true, false).is_empty());
    assert_eq!(app.focused_page_field().unwrap().field.text(), "one\ntwo\n");
    delete_for_test(&dir).unwrap();
}

/// 声明接收图片的输入框收到剪贴板中的图片，发给插件的是 base64，不插入文字，超过上限的图片
/// 被拒绝。
#[test]
fn pasting_an_image_into_an_accepting_input_sends_it_to_the_plugin() {
    let (mut app, dir) = page_app("plugin-page-paste-image");
    let doc = app.editor.active().unwrap().id;
    render_nodes(
        &mut app,
        vec![
            node(
                "input",
                &[("id", text("msg")), ("images", Json::Bool(true))],
            ),
            node("input", &[("id", text("plain"))]),
            node("button", &[("id", text("send")), ("text", text("Send"))]),
        ],
    );
    paint(&mut app);
    let sent = |app: &mut App| {
        sent_messages(app)
            .into_iter()
            .filter(|m| {
                matches!(
                    m.get("method").and_then(Json::as_str),
                    Some("winc/paste" | "winc/submit" | "winc/click")
                )
            })
            .collect::<Vec<_>>()
    };
    app.focus_page_field(doc, "msg".into());
    app.clipboard.copied = Some("ignored text".into());
    app.clipboard.copied_image = Some(vec![0x89, b'P', b'N', b'G']);
    app.code_fake_sent("acme.a");
    app.paste();
    app.insert_field_text("caption");
    app.page_field_key(
        &winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter),
        false,
    );
    app.insert_field_text(" next");
    app.code_tick(Instant::now());
    app.wait_page_files("acme.a");
    let events = sent(&mut app);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].get("method"), Some(&text("winc/paste")));
    assert_eq!(events[1].get("method"), Some(&text("winc/submit")));
    assert_eq!(
        events[1].get("params").unwrap().get("value"),
        Some(&text("caption"))
    );
    let params = events[0].get("params").unwrap();
    assert_eq!(params.get("id"), Some(&text("msg")));
    assert_eq!(params.get("mime"), Some(&text("image/png")));
    assert_eq!(params.get("data"), Some(&text("iVBORw==")));
    assert_eq!(
        app.focused_page_field().unwrap().field.text(),
        "caption next"
    );

    app.paste();
    paint(&mut app);
    let at = app
        .hits
        .plugin_page
        .iter()
        .position(|(_, hit)| &*hit.id == "send")
        .unwrap();
    let rect = app.hits.plugin_page[at].0;
    app.pointer.mouse = (rect.x + 1.0, rect.y + 1.0);
    app.click_page_button(at);
    app.wait_page_files("acme.a");
    let events = sent(&mut app);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].get("method"), Some(&text("winc/paste")));
    assert_eq!(events[1].get("method"), Some(&text("winc/click")));
    app.focus_page_field(doc, "msg".into());

    let small = dir.join("small.png");
    let large = dir.join("large.png");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    winc_backend::fs::write(&small, &png).unwrap();
    png.resize(3_000_001, 0);
    winc_backend::fs::write(&large, &png).unwrap();
    app.clipboard.copied_files = vec![large, small];
    app.paste();
    app.wait_page_files("acme.a");
    let events = sent(&mut app);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].get("method"), Some(&text("winc/paste")));
    assert_eq!(
        app.notices.top().unwrap().text,
        t!("plugin-page-image-too-large")
    );

    // 文件不含图片时，旧操作不能把文字插入后来获得焦点的输入框。
    app.clipboard.copied = Some(" fallback".into());
    app.clipboard.copied_files = vec![dir.join("short.rs")];
    app.clipboard.copied_image = None;
    app.paste();
    app.focus_page_field(doc, "plain".into());
    app.wait_page_files("acme.a");
    assert_eq!(app.focused_page_field().unwrap().field.text(), "");
    app.focus_page_field(doc, "msg".into());
    assert_eq!(
        app.focused_page_field().unwrap().field.text(),
        "caption next fallback"
    );
    app.clipboard.copied_files.clear();
    app.clipboard.copied_image = Some(png);
    app.paste();
    app.wait_page_files("acme.a");
    assert!(sent(&mut app).is_empty());
    assert_eq!(
        app.focused_page_field().unwrap().field.text(),
        "caption next fallback"
    );

    app.focus_page_field(doc, "plain".into());
    app.clipboard.copied = Some("ignored text".into());
    app.clipboard.copied_image = Some(vec![0x89, b'P', b'N', b'G']);
    app.paste();
    assert!(sent(&mut app).is_empty());
    assert_eq!(
        app.focused_page_field().unwrap().field.text(),
        "ignored text"
    );
    delete_for_test(&dir).unwrap();
}
