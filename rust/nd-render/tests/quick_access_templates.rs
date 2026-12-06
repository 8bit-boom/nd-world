use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn quick_access_is_wired_into_both_home_variants() {
    let root = root();
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    for name in [
        "base.html",
        "index.html",
        "index_player.html",
        "workbench.html",
        "workbench/_panels.html",
        "export_hub.html",
        "ai_chat/_tab_chat.html",
        "entities/detail.html",
        "entities/list.html",
        "entities/form.html",
        "sessions/player_list.html",
        "board.html",
        "schematic.html",
        "schematic_view.html",
    ] {
        env.get_template(name)
            .unwrap_or_else(|err| panic!("{name} does not compile: {err}"));
    }

    let base = fs::read_to_string(root.join("assets/templates/base.html")).unwrap();
    assert!(base.contains("/static/js/quick-access.js"));
    assert!(base.contains("/static/js/nd-modal.js"));
    assert!(base.contains("/static/js/nd-a11y-controls.js"));
    assert!(base.contains("nav-palette-launcher"));
    assert!(base.contains("data-user-id=") && base.contains("data-world-id="));
    for home in ["index.html", "index_player.html"] {
        let source = fs::read_to_string(root.join("assets/templates").join(home)).unwrap();
        assert!(
            source.contains("data-quick-access"),
            "{home} does not expose the Continue surface"
        );
    }
    let player_home = fs::read_to_string(root.join("assets/templates/index_player.html")).unwrap();
    assert!(player_home.contains("id=\"ps-now\""));
    assert!(player_home.contains("/static/js/player-home-now.js"));
    let workbench = fs::read_to_string(root.join("assets/templates/workbench.html")).unwrap();
    assert!(workbench.contains("/static/js/workbench-input-memory.js"));
    let export = fs::read_to_string(root.join("assets/templates/export_hub.html")).unwrap();
    assert!(
        export.contains("/admin/backup/restore/preview") || export.contains("restore-preview.js")
    );
}
