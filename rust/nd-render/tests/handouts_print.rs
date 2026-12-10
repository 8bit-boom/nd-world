use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn handouts_print_opens_its_window_inside_the_click() {
    let root = root();
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    env.get_template("handouts_gallery.html").unwrap_or_else(|err| panic!("handouts_gallery.html does not compile: {err}"));

    let source = fs::read_to_string(root.join("assets/templates/handouts_gallery.html")).unwrap();
    let start = source.find("async function printSelected").expect("printSelected exists");
    let body = &source[start..];
    let open = body.find("window.open(").expect("the window is opened");
    let fetch = body.find("await fetch('/handouts/print'").expect("the handouts are fetched");
    assert!(open < fetch, "window.open must come before the await, or iOS Safari blocks the pop-up");
    assert!(source.contains("if (!w)"));
}
