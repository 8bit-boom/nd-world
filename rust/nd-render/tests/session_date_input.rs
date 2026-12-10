use std::{fs, path::PathBuf};

#[test]
fn session_date_is_a_picker_only_when_the_value_is_iso_or_empty() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    env.get_template("sessions/detail.html")
        .unwrap_or_else(|err| panic!("sessions/detail.html does not compile: {err}"));
    let src = fs::read_to_string(root.join("assets/templates/sessions/detail.html")).unwrap();
    let start = src.find("<input name=\"session_date\"").expect("the session_date input exists");
    let end = start + src[start..].find("/>").unwrap();
    let input = &src[start..end];
    assert!(input.contains("type=\"date\""));
    assert!(input.contains("type=\"text\""));
    assert!(input.contains("|length == 10"), "only ISO-shaped values get the picker");
    assert!(input.contains("placeholder=\"YYYY-MM-DD\""));
}
