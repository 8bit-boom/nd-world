use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(root: &PathBuf, rel: &str) -> String {
    fs::read_to_string(root.join("assets/templates").join(rel)).unwrap()
}

#[test]
fn settings_deep_links_have_their_anchors() {
    let root = root();
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    for name in [
        "settings.html",
        "ai_chat.html",
        "audio_library.html",
        "media_rename/index.html",
    ] {
        env.get_template(name)
            .unwrap_or_else(|err| panic!("{name} does not compile: {err}"));
    }
    let settings = read(&root, "settings.html");
    for id in [
        "sys-legacy-ollama",
        "studio-server",
        "studio-export-card",
        "sys-generation-tuning",
        "sys-model-overrides",
        "cl-card",
        "llm-api-key",
        "studio-caps-btn",
    ] {
        assert!(settings.contains(&format!("id=\"{id}\"")), "missing id {id}");
    }
    assert!(settings.contains("role=\"tablist\""));
    assert!(settings.contains("history.replaceState"));
    let chat = read(&root, "ai_chat.html");
    assert!(!chat.contains("href=\"/settings#system\""));
    assert!(chat.contains("/settings?tab=system#llm-api-key"));
}

#[test]
fn studio_hints_are_loaded_on_every_page() {
    let root = root();
    let base = read(&root, "base.html");
    assert!(base.contains("/static/js/studio-hints.js"));
}

#[test]
fn studio_connect_checklist_is_in_settings() {
    let root = root();
    let settings = read(&root, "settings.html");
    assert!(settings.contains("id=\"studio-setup\""));
    assert!(settings.contains("/static/js/studio-setup.js"));
}

#[test]
fn studio_pages_follow_a_running_operation_after_a_reload() {
    let root = root();
    let env = nd_render::environment(&root.join("assets/templates"), &root.join("static"));
    for name in ["settings.html", "audio_library.html"] {
        env.get_template(name).unwrap_or_else(|err| panic!("{name} does not compile: {err}"));
        assert!(read(&root, name).contains("/static/js/studio-ops.js"), "{name}");
    }
}

#[test]
fn chat_composers_load_the_composer_memory() {
    let root = root();
    for name in ["ai_chat.html", "workbench.html"] {
        assert!(read(&root, name).contains("/static/js/composer-memory.js"), "{name}");
    }
}
