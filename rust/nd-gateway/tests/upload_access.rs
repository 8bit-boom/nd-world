//! Who may have a file under /uploads/: the people of the world it belongs to and the GM; a chat upload is used only by whoever
//! uploaded it, or the GM. Every kind of file is checked from a member, someone of another world, and the GM.
mod common;
use axum::http::{header, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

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

/// User `id` as a member of `worlds` with `role`, signed in.
async fn member(t: &common::TestApp, id: i64, name: &str, role: &str, worlds: &[i64]) -> String {
    let email = format!("{name}@example.test");
    common::add_user(t, id, &email, role);
    sql(t, &format!("DELETE FROM world_memberships WHERE user_id = {id}"));
    for w in worlds {
        sql(t, &format!("INSERT INTO world_memberships (world_id, user_id, role) VALUES ({w}, {id}, '{role}')"));
    }
    common::login(t, &email, &format!("pw-{email}")).await
}

async fn site() -> Site {
    let t = common::start("test.db").await;
    sql(&t, "INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other'); UPDATE worlds SET players_can_use_ai_chat = 1");
    let ann = member(&t, 2, "ann", "player", &[1]).await;
    let bob = member(&t, 3, "bob", "player", &[2]).await;
    Site { t, ann, bob }
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(2, 2).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A file put under uploads/ by hand: no record of it, like one from before this change.
fn put(t: &common::TestApp, rel: &str) -> String {
    let path = t.dir.path().join("uploads").join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, png()).unwrap();
    format!("/uploads/{rel}")
}

async fn status(s: &Site, cookie: &str, url: &str) -> StatusCode {
    common::send(&s.t.app, "GET", url, cookie, None, &[]).await.0
}

/// A file of the first world: Ann and the GM get it, Bob does not.
async fn assert_first_world_only(s: &Site, url: &str) {
    assert_eq!(status(s, &s.ann, url).await, StatusCode::OK, "member: {url}");
    assert_eq!(status(s, &s.bob, url).await, StatusCode::NOT_FOUND, "another world: {url}");
    assert_eq!(status(s, &s.t.gm, url).await, StatusCode::OK, "GM: {url}");
}

async fn assert_open(s: &Site, url: &str) {
    for who in [&s.ann, &s.bob, &s.t.gm] {
        assert_eq!(status(s, who, url).await, StatusCode::OK, "{url}");
    }
}

fn entity(t: &common::TestApp, world: i64, column: &str, value: &str) {
    db(t).execute(&format!("INSERT INTO entities (world_id, kind, name, visible_to_players, {column}) VALUES (?1, 'npc', 'N', 1, ?2)"),
        rusqlite::params![world, value]).unwrap();
}

#[tokio::test]
async fn what_the_world_content_names_belongs_to_that_world() {
    let s = site().await;
    let t = &s.t;
    let portrait = put(t, "portrait-of-a.png");
    entity(t, 1, "image_url", &portrait);
    let in_body = put(t, "gallery/in-body.png");
    entity(t, 1, "body", &format!("See ![x]({in_body})"));
    let kept = put(t, "gallery/kept.png");
    entity(t, 1, "media_images_json", &json!([{"url": kept}]).to_string());
    let noted = put(t, "gallery/noted.png");
    entity(t, 1, "name", "with a note");
    sql(t, &format!("INSERT INTO entity_notes (entity_id, content, visible_to_players) VALUES ((SELECT max(id) FROM entities), '<img src=\"{noted}\">', 1)"));
    let (song, film, poster, doc) = (put(t, "audio/song.png"), put(t, "video/film.png"), put(t, "video/poster.png"), put(t, "pages/doc.png"));
    sql(t, &format!("INSERT INTO audio_clips (world_id, name, file_url) VALUES (1, 's', '{song}');
        INSERT INTO video_clips (world_id, name, file_url, poster_url) VALUES (1, 'f', '{film}', '{poster}');
        INSERT INTO page_docs (world_id, name, file_url) VALUES (1, 'd', '{doc}')"));
    let (icon, handout, album, prop) = (put(t, "gallery/icon.png"), put(t, "gallery/handout.png"), put(t, "gallery/album.png"), put(t, "props/prop.png"));
    sql(t, &format!("INSERT INTO calendar_day_icons (world_id, day, image_url, label) VALUES (1, 1, '{icon}', '');
        INSERT INTO world_handouts (world_id, url, label) VALUES (1, '{handout}', '');
        INSERT INTO image_albums (world_id, name, image_urls_json) VALUES (1, 'a', '[\"{album}\"]');
        INSERT INTO map_props (world_id, name, file_url) VALUES (1, 'p', '{prop}')"));
    let home = put(t, "home/background.png");
    sql(t, &format!("UPDATE worlds SET home_background_url = '{home}' WHERE id = 1"));
    let staged = put(t, "gallery/on-screen.png");
    sql(t, &format!("INSERT INTO shared_state (key, value, n) VALUES ('stage:1', '{{\"current\":{{\"url\":\"{staged}\"}}}}', 1)"));
    let quest = put(t, "gallery/quest.png");
    sql(t, &format!("INSERT INTO quests (world_id, title, body, visible_to_players) VALUES (1, 'q', '![]({quest})', 1)"));
    // a character's portrait, a generated picture, and an NPC's spoken reply (named only by that player's conversation)
    let (face, made, spoken) = (put(t, "portraits/face.png"), put(t, "ai-images/made.png"), put(t, "npc-talk/npc1-u2-m1.png"));
    sql(t, &format!("INSERT INTO player_characters (world_id, owner_user_id, name, portrait_url) VALUES (1, 2, 'P', '{face}');
        INSERT INTO image_jobs (world_id, created_by_user_id, result_urls_json) VALUES (1, 2, '[\"{made}\"]');
        INSERT INTO chat_sessions (world_id, user_id, surface, messages_json) VALUES (1, 2, 'npc', '[{{\"audio\":\"{spoken}\"}}]')"));
    for url in [&face, &made, &spoken] {
        assert_first_world_only(&s, url).await;
    }
    for url in [&portrait, &in_body, &kept, &noted, &song, &film, &poster, &doc, &icon, &handout, &album, &prop, &home, &staged, &quest] {
        assert_first_world_only(&s, url).await;
    }
    // the second world's own, the other way round
    let theirs = put(t, "gallery/theirs.png");
    entity(t, 2, "image_url", &theirs);
    assert_eq!(status(&s, &s.bob, &theirs).await, StatusCode::OK);
    assert_eq!(status(&s, &s.ann, &theirs).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn copies_of_a_picture_and_other_spellings_follow_the_original() {
    let s = site().await;
    let t = &s.t;
    put(t, "gallery/a b.png");
    put(t, "gallery/a b_thumb.webp");
    entity(t, 1, "body", "![x](/uploads/gallery/a%20b.png)");
    assert_first_world_only(&s, "/uploads/gallery/a%20b.png").await;
    assert_first_world_only(&s, "/uploads/gallery/a%20b_thumb.webp").await;
    // the thumbnail asked for in the other format, and the lightbox's copy
    assert_first_world_only(&s, "/uploads/gallery/a%20b_thumb.avif").await;
    assert_first_world_only(&s, "/uploads/gallery/a%20b.png?display=1").await;
    assert_ne!(common::send(&t.app, "HEAD", "/uploads/gallery/a%20b.png", &s.bob, None, &[]).await.0, StatusCode::OK);
    // neither `..` nor `?w=` gets around it
    assert_eq!(status(&s, &s.bob, "/uploads/x/../gallery/a%20b.png").await, StatusCode::NOT_FOUND);
    assert_eq!(status(&s, &s.bob, &format!("{}?w=default", "/uploads/gallery/a%20b.png")).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn folders_and_map_files_that_name_their_world() {
    let s = site().await;
    let t = &s.t;
    assert_first_world_only(&s, &put(t, "themes/1/0123456789abcdef0123456789abcdef.png")).await;
    sql(t, "INSERT INTO game_sessions (id, world_id, title) VALUES (5, 1, 's')");
    assert_first_world_only(&s, &put(t, "session_media/5/clip.png")).await;
    let maps = t.dir.path().join("maps");
    std::fs::create_dir_all(&maps).unwrap();
    let marker = put(t, "gallery/marker.png");
    std::fs::write(maps.join("city.json"), json!({"world_id": 1, "name": "City", "markers": [{"image": marker}]}).to_string()).unwrap();
    assert_first_world_only(&s, &put(t, "maps/city.png")).await;
    assert_first_world_only(&s, &marker).await;
    // a schematic's picture, its embed, and its HTML file; a strict map's original stays with those who edit maps
    let (bg, embed, html) = (put(t, "schematics/room.png"), put(t, "schematics/embeds/chart.png"), put(t, "schematics/old.png"));
    sql(t, &format!("INSERT INTO schematics (world_id, name, slug, image_url, html_file, elements_json) VALUES (1, 'r', 'room', '{bg}', 'old.png', '[{{\"href\":\"{embed}\"}}]')"));
    for url in [&bg, &embed, &html] {
        assert_first_world_only(&s, url).await;
    }
    let secret = put(t, "schematics/strict.png");
    sql(t, &format!("INSERT INTO schematics (world_id, name, slug, image_url, elements_json, fog_json) VALUES (1, 's', 'strict', '{secret}', '[]', '{{\"enabled\": true, \"strict\": true}}')"));
    assert_eq!(status(&s, &s.ann, &secret).await, StatusCode::NOT_FOUND, "a player of the world: the strict map's original");
    assert_eq!(status(&s, &s.bob, &secret).await, StatusCode::NOT_FOUND);
    assert_eq!(status(&s, &s.t.gm, &secret).await, StatusCode::OK);
}

#[tokio::test]
async fn what_nothing_can_be_said_about_stays_as_it_was() {
    let s = site().await;
    let t = &s.t;
    // an old orphan, and a site-wide library row that belongs to no world
    let orphan = put(t, "gallery/orphan.png");
    assert_open(&s, &orphan).await;
    let library = put(t, "props/shared.png");
    sql(t, &format!("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 't', 't-lib', '[{{\"picture\":\"{library}\"}}]')"));
    assert_open(&s, &library).await;
    // shared by both worlds: both get it
    let both = put(t, "gallery/both.png");
    entity(t, 1, "image_url", &both);
    entity(t, 2, "body", &format!("![]({both})"));
    assert_open(&s, &both).await;
    // signed out, nothing under uploads/ is served, as before; the sign-in page and a character's share link work
    assert_ne!(status(&s, "", &orphan).await, StatusCode::OK);
    assert_eq!(status(&s, "", "/login").await, StatusCode::OK);
    sql(t, "INSERT INTO player_characters (id, world_id, owner_user_id, name) VALUES (9, 1, 2, 'Nyx');
        INSERT INTO character_shares (world_id, character_id, token, revoked) VALUES (1, 9, 'tok123', 0)");
    let (code, _, body) = common::send(&t.app, "GET", "/share/tok123", "", None, &[]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    // a member of every world is never refused
    let both_worlds = member(t, 4, "cat", "player", &[1, 2]).await;
    let mine = put(t, "gallery/first.png");
    entity(t, 1, "image_url", &mine);
    assert_eq!(status(&s, &both_worlds, &mine).await, StatusCode::OK);
}

#[tokio::test]
async fn text_a_player_writes_does_not_open_another_worlds_picture() {
    let s = site().await;
    let t = &s.t;
    let url = put(t, "gallery/a-only.png");
    entity(t, 1, "image_url", &url);
    sql(t, &format!("INSERT INTO player_characters (id, world_id, owner_user_id, name, backstory, equipment_json) VALUES (7, 2, 3, 'B', '![]({url})', '[{{\"name\":\"{url}\"}}]');
        INSERT INTO character_keepsakes (world_id, character_id, kind, url, saved_by, name) VALUES (2, 7, 'image', '{url}', 'player', 'k');
        INSERT INTO parties (world_id, name, notes) VALUES (2, 'p', '![]({url})');
        INSERT INTO quests (world_id, title, body, created_by_user_id) VALUES (2, 'q', '![]({url})', 3);
        INSERT INTO chat_sessions (world_id, user_id, messages_json) VALUES (2, 3, '[{{\"content\":\"{url}\"}}]');
        INSERT INTO schematics (world_id, name, slug, elements_json) VALUES (2, 'm', 'm2', '[{{\"name\":\"{url}\"}}]')"));
    assert_first_world_only(&s, &url).await;
    // a picture only a player's own text names belongs to that player's world
    let noted = put(t, "gallery/b-notes.png");
    sql(t, &format!("UPDATE player_characters SET notes = '![]({noted})' WHERE id = 7"));
    assert_eq!(status(&s, &s.bob, &noted).await, StatusCode::OK);
    assert_eq!(status(&s, &s.ann, &noted).await, StatusCode::NOT_FOUND);
}

/// The URL an upload route answered with.
fn url_of(body: &str) -> String {
    serde_json::from_str::<Value>(body).unwrap()["url"].as_str().unwrap_or_else(|| panic!("{body}")).to_string()
}

async fn upload(t: &common::TestApp, cookie: &str, path: &str) -> String {
    let (code, _, body) = common::send_multipart(&t.app, path, cookie, &[], Some(("file", "pic.png", "image/png", png()))).await;
    assert_eq!(code, StatusCode::OK, "{path}: {body}");
    url_of(&body)
}

#[tokio::test]
async fn an_upload_belongs_to_the_world_it_was_made_in_before_anything_names_it() {
    let s = site().await;
    let t = &s.t;
    let helper = member(t, 4, "helper", "assistant", &[1]).await;
    for (who, path) in [(&s.ann, "/api/ai/attachments/upload"), (&helper, "/api/upload-image"), (&s.ann, "/api/characters/upload-image")] {
        let url = upload(t, who, path).await;
        assert_first_world_only(&s, &url).await;
    }
    // Bob pasting the address into his own notes changes nothing
    let url = upload(t, &s.ann, "/api/ai/attachments/upload").await;
    sql(t, &format!("INSERT INTO player_characters (world_id, owner_user_id, name, backstory) VALUES (2, 3, 'B', '{url}')"));
    assert_first_world_only(&s, &url).await;
    // but the uploader may carry their own picture to another world of theirs, where its people see it
    let dee = member(t, 5, "dee", "player", &[1]).await;
    let url = upload(t, &dee, "/api/characters/upload-image").await;
    sql(t, "INSERT INTO world_memberships (world_id, user_id, role) VALUES (2, 5, 'player')");
    assert_eq!(status(&s, &s.bob, &url).await, StatusCode::NOT_FOUND);
    sql(t, &format!("INSERT INTO player_characters (world_id, owner_user_id, name, backstory) VALUES (2, 5, 'D', '![]({url})')"));
    assert_eq!(status(&s, &s.bob, &url).await, StatusCode::OK);
}

#[tokio::test]
async fn private_answers_are_not_kept_for_the_next_person() {
    let s = site().await;
    let t = &s.t;
    let attached = upload(t, &s.ann, "/api/ai/attachments/upload").await;
    let pic = put(t, "gallery/p.png");
    entity(t, 1, "image_url", &pic);
    let cache = |cookie: &str, url: &str| {
        let (app, cookie, url) = (t.app.clone(), cookie.to_string(), url.to_string());
        async move { common::send(&app, "GET", &url, &cookie, None, &[]).await.1.get(header::CACHE_CONTROL).unwrap().to_str().unwrap().to_string() }
    };
    assert_eq!(cache(&s.ann, &attached).await, "private, no-cache");
    assert_eq!(cache(&s.ann, &pic).await, "private, max-age=31536000, immutable");
    assert_eq!(cache(&s.bob, &pic).await, "no-store");
}

#[tokio::test]
async fn an_upgraded_database_needs_no_step_and_a_deleted_worlds_files_stay_closed() {
    let s = site().await;
    let t = &s.t;
    // a database from before: no table. Content still says whose a file is, and nothing fails
    sql(t, "DROP TABLE upload_owners");
    let pic = put(t, "gallery/old.png");
    entity(t, 1, "image_url", &pic);
    assert_first_world_only(&s, &pic).await;
    nd_gateway::startup::init_db(&t.cfg);
    db(t).query_row("SELECT count(*) FROM upload_owners", [], |r| r.get::<_, i64>(0)).unwrap();
    // uploaded in the second world, then the world goes: its id is free again, the file is not for the next one
    let theirs = upload(t, &s.bob, "/api/characters/upload-image").await;
    let (code, _, body) = common::send_form(&t.app, "/worlds/2/delete", &t.gm, "").await;
    assert!(code.is_redirection(), "{code} {body}");
    assert!(t.dir.path().join("uploads").join(theirs.trim_start_matches("/uploads/")).is_file());
    sql(t, "INSERT INTO worlds (id, name, slug) VALUES (2, 'New', 'new'); INSERT INTO worlds (id, name, slug) VALUES (3, 'Third', 'third')");
    sql(t, "INSERT INTO world_memberships (world_id, user_id, role) VALUES (2, 3, 'player')");
    assert_eq!(status(&s, &s.bob, &theirs).await, StatusCode::NOT_FOUND);
    assert_eq!(status(&s, &s.t.gm, &theirs).await, StatusCode::OK);
}

async fn studio(seen: Arc<Mutex<Vec<String>>>) -> String {
    let router = axum::Router::new().fallback(move |uri: axum::http::Uri, _: axum::body::Bytes| {
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().push(uri.path().to_string());
            if uri.path().contains("transcri") {
                return ([("content-type", "application/json")], "{\"text\":\"the secret\"}".to_string());
            }
            ([("content-type", "text/event-stream")], "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string())
        }
    });
    common::mock_studio(router).await
}

fn ask(url: &str, kind: &str) -> Value {
    json!({"messages": [{"role": "user", "content": "What is in this?", "attachments": [{"kind": kind, "url": url, "name": "a", "text": ""}]}]})
}

#[tokio::test]
async fn a_chat_attachment_is_used_only_by_its_uploader_or_the_gm() {
    let s = site().await;
    let t = &s.t;
    let cat = member(t, 4, "cat", "player", &[1]).await;
    let helper = member(t, 5, "helper", "assistant", &[1]).await;
    let seen = Arc::new(Mutex::new(vec![]));
    common::point_ai_at(t, &studio(seen.clone()).await);
    let anns = upload(t, &s.ann, "/api/ai/attachments/upload").await;
    let gms = upload(t, &t.gm, "/api/ai/attachments/upload").await;
    let (code, _, body) = common::send_multipart(&t.app, "/api/ai/attachments/upload", &s.ann, &[], Some(("file", "voice.wav", "audio/wav", b"RIFFxxxx".to_vec()))).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let voice = url_of(&body);
    // an older transcription job says who uploaded its recording
    let old = put(t, "ai_attachments/old.wav");
    sql(t, &format!("INSERT INTO audio_jobs (world_id, created_by_user_id, purpose, filename, status, attachment_url) VALUES (1, 2, 'attachment', 'old.wav', 'done', '{old}')"));

    for path in ["/api/ai/stream", "/api/ai/chat/compact"] {
        for (who, url) in [(&cat, &anns), (&s.ann, &gms), (&helper, &anns), (&s.bob, &anns), (&cat, &old)] {
            let (code, _, body) = common::send(&t.app, "POST", path, who, Some(ask(url, "image")), &[]).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{path} {url}: {body}");
        }
    }
    for (who, url) in [(&cat, &voice), (&helper, &voice), (&cat, &old)] {
        let (code, _, body) = common::send(&t.app, "POST", "/api/stt/transcribe-upload", who, Some(json!({"url": url})), &[]).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{url}: {body}");
    }
    assert!(seen.lock().unwrap().is_empty(), "Studio was asked about a refused attachment");

    for (who, url) in [(&s.ann, &anns), (&t.gm, &anns), (&t.gm, &gms)] {
        let (code, _, body) = common::send(&t.app, "POST", "/api/ai/stream", who, Some(ask(url, "image")), &[]).await;
        assert_eq!(code, StatusCode::OK, "{url}: {body}");
    }
    for (who, url) in [(&s.ann, &voice), (&t.gm, &voice), (&s.ann, &old)] {
        let (code, _, body) = common::send(&t.app, "POST", "/api/stt/transcribe-upload", who, Some(json!({"url": url})), &[]).await;
        assert_eq!(code, StatusCode::OK, "{url}: {body}");
    }
    // an old upload nobody is recorded for: as before for those who may see it
    let orphan = put(t, "ai_attachments/orphan.png");
    let (code, _, body) = common::send(&t.app, "POST", "/api/ai/stream", &cat, Some(ask(&orphan, "image")), &[]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
}
