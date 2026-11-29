//! The map pages offer the private interactions drawer: a button, and the script that opens it.
use std::path::Path;

fn repo(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn live_map_and_editor_open_direct_interactions_beside_the_map() {
    for template in ["assets/templates/schematic_view.html", "assets/templates/schematic.html"] {
        let html = repo(template);
        assert!(html.contains("data-map-private"), "{template} needs the Private button");
        assert!(html.contains("/static/js/map-private-panel.js"), "{template} needs the drawer script");
    }
    let js = repo("static/js/map-private-panel.js");
    assert!(js.contains("/direct-interactions?embed=1"), "the drawer opens the embedded page");
    // The shared TV screen never gets private controls.
    assert!(!repo("assets/templates/schematic_tv.html").contains("map-private"));
}

#[test]
fn map_pages_load_the_event_scripts() {
    assert!(repo("assets/templates/schematic_view.html").contains("/static/js/map-events.js"));
    let editor = repo("assets/templates/schematic.html");
    assert!(editor.contains("/static/js/map-events-editor.js") && editor.contains("id=\"events-script\""));
    assert!(editor.contains("/static/js/map-events-form.js") && editor.contains("id=\"events-form\""), "the form view is wired in");
    // The shared TV screen never runs events.
    assert!(!repo("assets/templates/schematic_tv.html").contains("map-events"));
}
