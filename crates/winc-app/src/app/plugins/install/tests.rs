//! 安装时只接受索引固定的完整插件目录。

use super::*;

#[test]
fn registry_installs_only_the_selected_directory_and_rejects_changed_files() {
    use winc_editor::format::Cancel;
    use winc_preview::zip::write;

    let root = tempfile::tempdir().unwrap();
    let entry = &registry::parse_index(registry::SAMPLE.as_bytes())
        .unwrap()
        .entries[0];
    let prefix = format!("winc-zig-{}/plugins", entry.commit);
    let manifest = br#"{"manifestVersion":1,"type":"declarative","license":"MIT","id":"acme.zig","name":"Zig Tools","version":"1.0.0","winc":">=0.2.0"}"#;
    let zip = |readme: &[u8]| {
        let directory = format!("{prefix}/zig/");
        write(&[
            (&directory, b"", false),
            (&format!("{prefix}/zig/plugin.json"), manifest, false),
            (&format!("{prefix}/zig/README.md"), readme, false),
            (
                &format!("{prefix}/zig/README.zh-CN.md"),
                "说明".as_bytes(),
                false,
            ),
            (&format!("{prefix}/zig/LICENSE"), b"MIT", false),
            (&format!("{prefix}/nord/plugin.json"), b"unrelated", false),
        ])
        .unwrap()
    };
    let prepare = |bytes: &[u8]| registry::prepare(entry, root.path(), bytes, &Cancel::default());
    assert!(prepare(&zip(b"changed")).is_err());
    let prepared = prepare(&zip(b"Zig")).unwrap();
    install(prepared).unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("acme.zig/README.md")).unwrap(),
        "Zig"
    );
    assert!(!fs::is_file(root.path().join("acme.zig/nord/plugin.json")));
}

#[test]
fn update_all_advances_past_plugin_blocked_by_dirty_pages() {
    let mut app = App::for_test(winc_editor::Editor::default(), Config::default());
    app.plugins = Some(Box::default());
    app.link.shared.record_other_dirty_plugin_page("acme.a");

    let mk = |id: &str| InstallPlugin {
        source: PathBuf::new(),
        archive: None,
        root: PathBuf::new(),
        id: id.into(),
        name: id.into(),
        version: "2.0.0".into(),
        permissions: Vec::new(),
        old: Some((PathBuf::from("/tmp/old"), Some("1.0.0".into()))),
        git_source: None,
        git_tree: None,
        temp: None,
        changelog: None,
        updating: true,
        unchanged: false,
        binary: None,
    };
    app.set_update_confirming_for_test("acme.a", [mk("acme.b")]);
    assert_eq!(app.plugin_update_current_id(), Some("acme.a"));
    app.install_plugin(mk("acme.a"));

    assert_ne!(app.plugin_update_current_id(), Some("acme.a"));
    assert_eq!(app.plugin_update_pending_len(), 0);
    assert!(!app.plugin_update_all_running());
}
