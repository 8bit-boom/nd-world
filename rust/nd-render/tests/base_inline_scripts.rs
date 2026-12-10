use std::{fs, path::PathBuf};

#[test]
fn base_html_keeps_only_templated_or_tiny_inline_scripts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    env.get_template("base.html").unwrap_or_else(|err| panic!("base.html does not compile: {err}"));
    let src = fs::read_to_string(root.join("assets/templates/base.html")).unwrap();
    let mut rest = src.as_str();
    let mut checked = 0;
    while let Some(i) = rest.find("<script") {
        let after = &rest[i..];
        let tag_end = after.find('>').unwrap();
        let tag = &after[..tag_end];
        let close = after.find("</script>").unwrap();
        if !tag.contains("src=") {
            let body = &after[tag_end + 1..close];
            assert!(
                body.contains("{{") || body.contains("{%") || body.len() < 300,
                "a static inline script of {} characters belongs in static/js: {}",
                body.len(),
                body.trim().chars().take(60).collect::<String>()
            );
            checked += 1;
        }
        rest = &after[close + 9..];
    }
    assert!(checked >= 1, "the templated inline blocks are still there");
}
