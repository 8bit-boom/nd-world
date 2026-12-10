use std::{fs, path::PathBuf};

#[test]
fn export_hub_has_the_snapshots_card() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    env.get_template("export_hub.html")
        .unwrap_or_else(|err| panic!("export_hub.html does not compile: {err}"));
    let src = fs::read_to_string(root.join("assets/templates/export_hub.html")).unwrap();
    assert!(src.contains("id=\"snapshots-run\""));
    assert!(src.contains("id=\"snapshots-list\""));
    assert!(src.contains("id=\"snapshots-last\""));
    assert!(src.contains("export-snapshots.js"));
}
