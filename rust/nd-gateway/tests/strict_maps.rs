//! A strict map (fog with strict secrecy): its players are sent only what the party has seen. No route may hand them the whole picture,
//! in any copy or spelling, while the GM, a map editor, players of other maps and the players' own fogged view keep working.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

const STRICT: &str = r#"{"enabled": true, "strict": true, "range": 2}"#;

struct Site {
    t: common::TestApp,
    /// a player of the first world
    ann: String,
    /// a player of the second world
    bob: String,
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn sql(t: &common::TestApp, q: &str) {
    db(t).execute_batch(q).unwrap_or_else(|e| panic!("{q}: {e}"));
}

async fn member(t: &common::TestApp, id: i64, name: &str, role: &str, world: i64) -> String {
    let email = format!("{name}@example.test");
    common::add_user(t, id, &email, role);
    sql(t, &format!("DELETE FROM world_memberships WHERE user_id = {id}; INSERT INTO world_memberships (world_id, user_id, role) VALUES ({world}, {id}, '{role}')"));
    common::login(t, &email, &format!("pw-{email}")).await
}

async fn site() -> Site {
    let t = common::start("test.db").await;
    sql(&t, "INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')");
    let ann = member(&t, 2, "ann", "player", 1).await;
    let bob = member(&t, 3, "bob", "player", 2).await;
    Site { t, ann, bob }
}

/// A 400 x 400 picture, red all over.
fn red() -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 400, image::Rgb([255, 0, 0]))).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn put(t: &common::TestApp, rel: &str) -> String {
    let path = t.dir.path().join("uploads").join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, red()).unwrap();
    format!("/uploads/{rel}")
}

/// A map of the first world with one player token in its top left corner.
fn map(t: &common::TestApp, slug: &str, image_url: &str, fog: &str) {
    let token = json!([{"id": "t1", "type": "token", "pc_id": 9, "x": 50, "y": 50}]).to_string();
    db(t).execute("INSERT INTO schematics (world_id, name, slug, image_url, elements_json, fog_json, canvas_width, canvas_height, grid_type, grid_config_json)
        VALUES (1, ?1, ?1, ?2, ?3, ?4, 400, 400, 'square', '{\"cell_size\": 40}')", rusqlite::params![slug, image_url, token, fog]).unwrap();
}

async fn get(s: &Site, cookie: &str, url: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let req = Request::builder().method("GET").uri(url).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    let (parts, body) = s.t.app.clone().oneshot(req).await.unwrap().into_parts();
    (parts.status, parts.headers, to_bytes(body, 32 * 1024 * 1024).await.unwrap().to_vec())
}

async fn status(s: &Site, cookie: &str, url: &str) -> StatusCode {
    get(s, cookie, url).await.0
}

async fn text(s: &Site, cookie: &str, url: &str) -> String {
    let (code, _, body) = get(s, cookie, url).await;
    assert_eq!(code, StatusCode::OK, "{url}");
    String::from_utf8_lossy(&body).into_owned()
}

/// Refused to a player of the map's world (and of another), sent to the GM.
async fn assert_withheld(s: &Site, url: &str) {
    assert_eq!(status(s, &s.ann, url).await, StatusCode::NOT_FOUND, "player of the world: {url}");
    assert_eq!(status(s, &s.bob, url).await, StatusCode::NOT_FOUND, "another world: {url}");
    assert_eq!(status(s, &s.t.gm, url).await, StatusCode::OK, "GM: {url}");
}

/// The strict map "keep": its picture and every copy the app makes of one.
fn keep(t: &common::TestApp) -> Vec<String> {
    let all: Vec<String> = ["keep.png", "keep.webp", "keep.avif", "keep.jpg", "keep_thumb.webp", "keep_thumb.avif", "keep_display.webp", "keep_display.avif"]
        .iter().map(|n| put(t, &format!("schematics/{n}"))).collect();
    map(t, "keep", &all[0], STRICT);
    all
}

#[tokio::test]
async fn no_copy_of_a_strict_maps_picture_reaches_a_player() {
    let s = site().await;
    let urls = keep(&s.t);
    let mut leaked = vec![];
    for url in &urls {
        if status(&s, &s.ann, url).await == StatusCode::OK {
            leaked.push(url.clone());
        }
    }
    assert!(leaked.is_empty(), "served to a player: {leaked:?}");
    for url in &urls {
        assert_withheld(&s, url).await;
    }
}

#[tokio::test]
async fn no_spelling_of_the_address_reaches_a_player() {
    let s = site().await;
    keep(&s.t);
    for url in [
        "/uploads/schematics/keep.png?display=1",
        "/uploads/schematics/keep.png?w=default",
        "/uploads/schematics/%6Beep.png",
        "/uploads/schematics%2Fkeep.png",
        "/uploads/x/../schematics/keep.png",
        "/uploads/x/%2e%2e/schematics/keep.png",
        "/uploads//schematics/keep.png",
        "/uploads/./schematics/keep.png",
    ] {
        assert_eq!(status(&s, &s.ann, url).await, StatusCode::NOT_FOUND, "{url}");
        let (code, _, _) = common::send(&s.t.app, "HEAD", url, &s.ann, None, &[]).await;
        assert_ne!(code, StatusCode::OK, "HEAD {url}");
    }
    for url in ["/uploads/schematics/KEEP.PNG", "/static/uploads/schematics/keep.png", "/static/../uploads/schematics/keep.png"] {
        assert_ne!(status(&s, &s.ann, url).await, StatusCode::OK, "{url}");
    }
}

#[tokio::test]
async fn a_strict_picture_kept_outside_the_schematics_folder_is_withheld_too() {
    let s = site().await;
    let t = &s.t;
    let picture = put(t, "gallery/floor plan.png");
    let thumb = put(t, "gallery/floor plan_thumb.webp");
    map(t, "plan", "/uploads/gallery/floor%20plan.png", STRICT);
    for url in [&picture, &thumb] {
        assert_withheld(&s, &url.replace(' ', "%20")).await;
    }
    // an older picture left under the map's own name is the map's too
    map(t, "vault", &put(t, "schematics/cartographer-1.webp"), STRICT);
    assert_withheld(&s, &put(t, "schematics/vault.png")).await;
    // named by a world entry as well: the strict map still wins
    sql(t, "INSERT INTO entities (world_id, kind, name, visible_to_players, image_url) VALUES (1, 'location', 'L', 1, '/uploads/gallery/floor%20plan.png')");
    assert_eq!(status(&s, &s.ann, "/uploads/gallery/floor%20plan.png").await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn what_is_not_strict_is_served_as_before() {
    let s = site().await;
    let t = &s.t;
    let open = put(t, "schematics/open.png");
    let open_thumb = put(t, "schematics/open_thumb.webp");
    map(t, "open", &open, r#"{"enabled": true, "strict": false}"#);
    let unfogged = put(t, "schematics/unfogged.png");
    map(t, "unfogged", &unfogged, r#"{"enabled": false, "strict": true}"#);
    let neighbour = put(t, "schematics/keep-2.png");
    let embed = put(t, "schematics/embeds/chart.png");
    keep(t);
    sql(t, &format!("UPDATE schematics SET elements_json = '[{{\"type\":\"image\",\"href\":\"{embed}\",\"x\":0,\"y\":0,\"w\":40,\"h\":40}}]' WHERE slug = 'open'"));
    sql(t, &format!("INSERT INTO schematics (world_id, name, slug, image_url) VALUES (1, 'n', 'keep-2', '{neighbour}')"));
    for url in [&open, &open_thumb, &unfogged, &neighbour, &embed] {
        assert_eq!(status(&s, &s.ann, url).await, StatusCode::OK, "{url}");
    }
    // a picture a map may change under its own name, or make strict later, is asked about every time
    let (_, headers, _) = get(&s, &s.ann, &open).await;
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-cache");
}

#[tokio::test]
async fn an_assistant_who_edits_maps_keeps_the_original() {
    let s = site().await;
    let t = &s.t;
    let helper = member(t, 4, "helper", "assistant", 1).await;
    let urls = keep(t);
    for url in &urls {
        assert_eq!(status(&s, &helper, url).await, StatusCode::OK, "{url}");
    }
    sql(t, r#"UPDATE worlds SET section_access_json = '{"maps": {"assistant": "read"}}' WHERE id = 1"#);
    for url in &urls {
        assert_eq!(status(&s, &helper, url).await, StatusCode::NOT_FOUND, "{url}");
    }
}

#[tokio::test]
async fn the_players_fogged_view_works_and_shows_only_what_the_party_has_seen() {
    let s = site().await;
    let t = &s.t;
    keep(t);
    let page = text(&s, &s.ann, "/maps/schematic/keep/view").await;
    assert!(!page.contains("/uploads/schematics"), "the view page names the original");
    let data: Value = serde_json::from_str(&text(&s, &s.ann, "/maps/schematic/keep/view.json").await).unwrap();
    let masked = data["image_url"].as_str().unwrap().to_string();
    assert!(masked.starts_with("/maps/schematic/keep/bg.webp?v="), "{masked}");
    let (code, headers, body) = get(&s, &s.ann, &masked).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-cache");
    let picture = image::load_from_memory(&body).unwrap().to_rgb8();
    let near = picture.get_pixel(50, 50);
    let far = picture.get_pixel(380, 380);
    assert!(near[0] > 200 && near[1] < 60, "around the token: {near:?}");
    assert!(far[0] < 40 && far[1] < 40, "never seen: {far:?}");
    assert_ne!(status(&s, &s.bob, &masked).await, StatusCode::OK, "another world");
}

#[tokio::test]
async fn the_map_list_and_the_small_preview_do_not_give_a_strict_map_away() {
    let s = site().await;
    let t = &s.t;
    keep(t);
    let open = put(t, "schematics/open.png");
    map(t, "open", &open, "{}");
    let players = text(&s, &s.ann, "/maps").await;
    assert!(!players.contains("/uploads/schematics/keep"), "a player's map list names the strict picture");
    assert!(players.contains("/uploads/schematics/open"), "other maps keep their picture");
    assert!(players.contains("/maps/schematic/keep/view"), "the strict map is still listed and linked");
    assert!(text(&s, &s.t.gm, "/maps").await.contains("/uploads/schematics/keep"), "the GM keeps the picture");
    // the server-drawn preview inlines the picture: only the GM is let through to it
    let reader = member(t, 4, "reader", "assistant", 1).await;
    sql(t, r#"UPDATE worlds SET section_access_json = '{"maps": {"assistant": "read"}}' WHERE id = 1"#);
    for who in [&s.ann, &s.bob, &reader] {
        assert_eq!(status(&s, who, "/maps/schematic/keep/preview.svg").await, StatusCode::FORBIDDEN);
    }
    assert!(text(&s, &s.t.gm, "/maps/schematic/keep/preview.svg").await.contains("data:image/png;base64,"));
    assert!(!text(&s, &reader, "/maps").await.contains("/uploads/schematics/keep"), "an assistant who only reads maps");
    // a second, non-strict map on the same file does not print it either
    map(t, "copy", "/uploads/schematics/keep.png", "{}");
    assert!(!text(&s, &s.ann, "/maps").await.contains("/uploads/schematics/keep"));
}

#[tokio::test]
async fn a_character_export_does_not_carry_a_strict_picture_as_a_portrait() {
    let s = site().await;
    let t = &s.t;
    let picture = put(t, "imported-plan.png");
    map(t, "imported", &picture, STRICT);
    sql(t, &format!("INSERT INTO player_characters (id, world_id, owner_user_id, name, player_name, race, char_class, level, xp, backstory, notes, stats_json, skills_json, currency_json,
        equipment_json, feats_json, attacks_json, max_hp, current_hp, portrait_url) VALUES (9, 1, 2, 'P', 'Ann', 'Human', 'Hunter', 1, 0, '', '', '[]', '[]', '[]', '[]', '[]', '[]', 10, 10, '{picture}')"));
    let needle = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(red())
    };
    assert!(!text(&s, &s.ann, "/characters/9/export.ndc").await.contains(&needle), "the player's export");
    assert!(text(&s, &s.t.gm, "/characters/9/export.ndc").await.contains(&needle), "the GM's export");
}

/// A finished pyramid of one tile for the world map `slug`, the way `tiles::build` leaves it.
fn tiles(t: &common::TestApp, slug: &str, world: i64) -> String {
    let maps = t.dir.path().join("maps");
    std::fs::create_dir_all(&maps).unwrap();
    std::fs::write(maps.join(format!("{slug}.json")), json!({"world_id": world, "name": slug, "width": 256, "height": 256, "markers": []}).to_string()).unwrap();
    put(t, &format!("maps/{slug}.png"));
    let key = format!("{slug}-10000abcdef");
    let dir = t.dir.path().join("map_tiles").join(&key);
    std::fs::create_dir_all(dir.join("0")).unwrap();
    std::fs::write(dir.join("0/0_-1.webp"), b"tile").unwrap();
    std::fs::write(dir.join("meta.json"), "{}").unwrap();
    format!("/map-tiles/{key}/0/0_-1.webp")
}

#[tokio::test]
async fn map_tiles_go_to_the_people_of_the_maps_world() {
    let s = site().await;
    let t = &s.t;
    let first = tiles(t, "city", 1);
    let second = tiles(t, "far-land", 2);
    for (url, mine, other) in [(&first, &s.ann, &s.bob), (&second, &s.bob, &s.ann)] {
        assert_eq!(status(&s, mine, url).await, StatusCode::OK, "{url}");
        assert_eq!(status(&s, &s.t.gm, url).await, StatusCode::OK, "{url}");
        assert_eq!(status(&s, other, url).await, StatusCode::NOT_FOUND, "{url}");
        assert_ne!(status(&s, "", url).await, StatusCode::OK, "{url}");
        // a revalidating request is judged the same way
        let (code, _, _) = common::send(&t.app, "GET", url, other, None, &[("if-none-match", "\"x\"")]).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{url}");
        let (code, _, _) = common::send(&t.app, "HEAD", url, other, None, &[]).await;
        assert_ne!(code, StatusCode::OK, "{url}");
    }
}

#[tokio::test]
async fn a_world_maps_own_picture_stays_on_show() {
    let s = site().await;
    let t = &s.t;
    let tile = tiles(t, "city", 1);
    // a strict battle map drawn over the city map's picture hides nothing the city map page does not show
    map(t, "raid", "/uploads/maps/city.png", STRICT);
    assert_eq!(status(&s, &s.ann, "/uploads/maps/city.png").await, StatusCode::OK);
    assert_eq!(status(&s, &s.ann, &tile).await, StatusCode::OK);
    assert_eq!(status(&s, &s.ann, "/maps/city").await, StatusCode::OK);
}

#[tokio::test]
async fn the_second_screen_the_ai_routes_and_the_exports_give_a_player_nothing() {
    let s = site().await;
    let t = &s.t;
    let urls = keep(t);
    sql(t, "UPDATE worlds SET players_can_use_ai_chat = 1, players_can_ask_ai = 1");
    // the chat reads a player's attachment from the chat's own folder only
    let ask = json!({"messages": [{"role": "user", "content": "?", "attachments": [{"kind": "image", "url": urls[0], "name": "a", "text": ""}]}]});
    for path in ["/api/ai/stream", "/api/ai/chat/compact"] {
        let (code, _, body) = common::send(&t.app, "POST", path, &s.ann, Some(ask.clone()), &[]).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{path}: {body}");
    }
    // the agent (and its `look` at maps), the second screen, the studio and the whole-world downloads are not a player's
    let (code, _, body) = common::send(&t.app, "POST", "/api/ai/projects/1/agent", &s.ann, Some(json!({"goal": "look at keep"})), &[]).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{body}");
    for url in ["/display/map/keep", "/display/map/keep/data.json", "/cartographer", "/admin/backup.zip", "/export/book.zip", "/worlds/1/export.zip", "/maps/schematic/keep"] {
        assert_ne!(status(&s, &s.ann, url).await, StatusCode::OK, "{url}");
    }
}
