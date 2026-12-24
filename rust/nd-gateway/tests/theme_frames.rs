//! A layer with `frames` shows its pictures one after another: stored, compiled into a crossfade, and dropped or cut with a note when the list is wrong.
use nd_gateway::theme::{compile, schema};
use serde_json::{json, Value};

fn parse(v: Value) -> (schema::Theme, Vec<schema::Note>) {
    schema::parse(v.as_object().unwrap(), schema::Source::File)
}

fn dot(c: &str) -> Value {
    json!({"type": "svg", "svg": format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><circle cx='5' cy='5' r='4' fill='{c}'/></svg>")})
}

#[test]
fn frames_keep_their_order_and_every_picture_gets_its_own_start() {
    let (t, notes) = parse(json!({"v": 2, "assets": {"a": dot("#f00"), "b": dot("#0f0"), "c": dot("#00f")},
        "hero": {"emblem": {"layers": [{"frames": ["a", "b", "c"], "seconds": 30}]}}}));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(t.hero.emblem.as_ref().unwrap().layers[0].frames, ["a", "b", "c"]);
    assert!(["a", "b", "c"].iter().all(|n| t.used_assets().contains(n)), "{:?}", t.used_assets());
    let row = Value::Object(t.to_stored());
    assert_eq!(row["hero"]["emblem"]["layers"][0]["frames"], json!(["a", "b", "c"]));
    assert_eq!(row["hero"]["emblem"]["layers"][0]["seconds"], json!(30.0));
    assert!(row["hero"]["emblem"]["layers"][0].get("asset").is_none());
    let css = compile::compile(&t, "#ff0000");
    assert!(css.contains("@keyframes nd-th-frames-0{0%{opacity:0}10%,33.33"), "{css}");
    for k in 1..=3 {
        assert!(css.contains(&format!("> .nd-frame:nth-child({k}){{animation:nd-th-frames-0 30s linear ")), "{css}");
    }
}

#[test]
fn a_wrong_list_is_cut_or_dropped_and_said() {
    let (t, notes) = parse(json!({"v": 2, "assets": {"a": dot("#f00")}, "hero": {"emblem": {"layers": [
        {"frames": ["a", "missing"], "tint": "#fff", "builtin": "moon", "seconds": 1}, {"frames": ["nothing"]}, {"frames": "a"}]}}}));
    let layers = &t.hero.emblem.as_ref().unwrap().layers;
    assert_eq!(layers.len(), 1, "{notes:?}");
    assert_eq!((layers[0].frames.as_slice(), layers[0].tint.clone(), layers[0].round), (["a".to_string()].as_slice(), None, 4.0));
    assert!(notes.len() >= 4, "{notes:?}");
}
