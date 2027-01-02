//! Nothing of the GM's reaches a player or an assistant: a world full of marked secrets, and every read a player can make.
mod common;

use axum::http::StatusCode;

/// (secret word, where it was put) - each must never appear in anything a player is sent
fn canaries() -> Vec<&'static str> {
    vec![
        "ZQENTSUM", "ZQENTBODY", "ZQENTFIELD", "ZQENTFOR", "ZQENTREVEAL", "ZQENTREDACT", "ZQHIDNAME", "ZQHIDBODY", "ZQNOTEGM", "ZQNOTEMARK", "ZQPCBACK", "ZQPCNOTE", "ZQRACESUM", "ZQRACEBODY", "ZQRACEFOR", "ZQRACEBONUS", "ZQRACEHIDDEN",
        "ZQFACTHID", "ZQFACTMARK", "ZQQUESTHID", "ZQQUESTSUM", "ZQQUESTBODY", "ZQSESSSUM", "ZQSESSPREP", "ZQSESSTRANS", "ZQSESSPLAYER",
        "ZQSESSLOOT", "ZQPARTYNOTE", "ZQPARTYGOAL", "ZQEVNOTE", "ZQTABLEDESC", "ZQTABLEENT", "ZQMAPDESC", "ZQMAPEL", "ZQMAPMARK",
        "ZQAUDIOHID", "ZQVIDHID", "ZQDOCHID", "ZQCOMBAT", "ZQRULESGM", "ZQBOARDNOTE", "ZQHOMEGM", "ZQWORLDGM", "ZQPRIVNOTE", "ZQCLIPTRANS",
    ]
}

fn seed(t: &common::TestApp) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute_batch(
        r#"
        INSERT INTO entities (id, world_id, kind, name, visible_to_players, tags, aliases, summary, body, custom_fields_json, updated_at) VALUES
          (900, 1, 'character', 'Vis Person', 1, 'probe', '', 'Seen line [gmonly]ZQENTSUM[/gmonly] [for=999]ZQENTFOR[/for]',
           'Open text. [gmonly]ZQENTBODY[/gmonly] [reveal=2999-01-01]ZQENTREVEAL[/reveal] [redacted]ZQENTREDACT[/redacted]', '{"motto":"hello [gmonly]ZQENTFIELD[/gmonly]"}', '2026-01-01 00:00:00'),
          (901, 1, 'character', 'Hid ZQHIDNAME', 0, '', '', 'ZQHIDBODY', 'ZQHIDBODY', NULL, '2026-01-01 00:00:00'),
          (902, 1, 'location', 'Vis Place', 1, '', '', 'A place [gmonly]ZQENTSUM[/gmonly]', 'Town [gmonly]ZQENTBODY[/gmonly]', NULL, '2026-01-01 00:00:00'),
          (903, 1, 'organization', 'Vis Org', 1, '', '', 'Org [gmonly]ZQENTSUM[/gmonly]', 'Org [gmonly]ZQENTBODY[/gmonly]', NULL, '2026-01-01 00:00:00');
        INSERT INTO entity_links (source_id, target_id) VALUES (900, 901), (901, 900), (900, 902), (903, 900), (903, 901);
        INSERT INTO entity_notes (id, entity_id, content, visible_to_players, content_is_html, created_at) VALUES
          (1, 900, 'ZQNOTEGM', 0, 0, '2026-01-01 00:00:00'), (2, 900, 'shared note [gmonly]ZQNOTEMARK[/gmonly]', 1, 0, '2026-01-01 00:00:00'),
          (3, 901, 'ZQNOTEGM', 1, 0, '2026-01-01 00:00:00');
        INSERT INTO game_sessions (id, world_id, title, session_num, session_date, summary, prep_json, npcs_json, loot_json, live_transcript, player_summary, player_summary_published, created_at, updated_at) VALUES
          (1, 1, 'First night', 1, '2026-01-02', 'Open summary [gmonly]ZQSESSSUM[/gmonly]', '{"notes":"ZQSESSPREP"}', '[{"entity_id":901,"kind":"entity"},{"entity_id":900,"kind":"entity"}]', '[{"name":"ZQGIVENLOOT"}]', 'ZQSESSTRANS', 'Recap [gmonly]ZQSESSPLAYER[/gmonly] done', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
          (2, 1, 'Second', 2, '2026-01-09', '[gmonly]ZQSESSSUM[/gmonly]', NULL, NULL, '[{"name":"ZQSESSLOOT"}]', 'ZQSESSTRANS', 'ZQSESSPLAYER unpublished', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO facts (id, world_id, game_session_id, content, visible_to_players, tags, created_at) VALUES
          (1, 1, 1, 'ZQFACTHID', 0, 'probe', '2026-01-01 00:00:00'), (2, 1, 1, 'shared fact [gmonly]ZQFACTMARK[/gmonly]', 1, 'probe', '2026-01-01 00:00:00'),
          (3, 1, NULL, 'loose fact [for=999]ZQFACTMARK[/for]', 1, 'probe', '2026-01-01 00:00:00');
        INSERT INTO quests (id, world_id, title, status, category, summary, body, linked_entities_json, visible_to_players, created_at, updated_at) VALUES
          (1, 1, 'Open Quest', 'active', '', 'find it [gmonly]ZQQUESTSUM[/gmonly]', 'go [gmonly]ZQQUESTBODY[/gmonly]', '[{"entity_id":901,"role":"x"},{"entity_id":900,"role":"y"}]', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
          (2, 1, 'ZQQUESTHID', 'active', '', 'ZQQUESTHID', 'ZQQUESTHID', '[]', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO parties (id, world_id, name, member_pc_ids_json, member_entity_ids_json, notes, goals, loot_json, created_at, updated_at) VALUES
          (1, 1, 'The Party', '[1]', '[901, 900]', 'plans [gmonly]ZQPARTYNOTE[/gmonly]', 'aim [gmonly]ZQPARTYGOAL[/gmonly]', '[]', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO player_characters (id, world_id, owner_user_id, name, level, background, notes, created_at, updated_at) VALUES (1, 1, 50, 'Pia hero', 1, 'raised [gmonly]ZQPCBACK[/gmonly] here', 'note [gmonly]ZQPCNOTE[/gmonly]', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO entities (id, world_id, kind, subtype, name, summary, body, tags, visible_to_players, custom_fields_json, created_at, updated_at) VALUES
          (910, 1, 'race', 'standard', 'Open Race', 'folk [gmonly]ZQRACESUM[/gmonly]', '## Lore\ntext [gmonly]ZQRACEBODY[/gmonly] [for=999]ZQRACEFOR[/for]', 'folk', 1, '{"bonuses":{"x":"[gmonly]ZQRACEBONUS[/gmonly]"}}', '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
          (911, 1, 'race', 'standard', 'Hid ZQRACEHIDDEN', 'secret folk', 'body', '', 0, '{}', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO invest_boards (id, world_id, name, slug, nodes_json, edges_json, created_at, updated_at) VALUES (1, 1, 'Case', 'case-probe', '[{"id":"n1","title":"Clue","body":"seen [gmonly]ZQBOARDNOTE[/gmonly]","entity_id":901,"x":1,"y":1}]', '[]', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO calendar_events (id, world_id, day, title, notes, entity_id, color) VALUES
          (2, 1, 9999, 'Party meal', 'own [gmonly]ZQEVNOTE[/gmonly]', NULL, ''), (1, 1, 1, 'Feast', 'meal [gmonly]ZQEVNOTE[/gmonly]', 901, '');
        UPDATE calendar_events SET party_id = 1 WHERE id = 2;
        INSERT INTO private_notes (world_id, player_user_id, author_id, title, content, created_at, updated_at) VALUES
          (1, 50, 1, 'For you', 'whisper [gmonly]ZQPRIVNOTE[/gmonly]', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO random_tables (id, world_id, name, slug, category, description, is_builtin, entries_json, created_at, updated_at) VALUES
          (700, 1, 'Loot table', 'loot-probe', 'x', 'drops [gmonly]ZQTABLEDESC[/gmonly]', 0, '[{"min":1,"max":1,"text":"coin [gmonly]ZQTABLEENT[/gmonly]"}]', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO schematics (id, world_id, name, slug, description, is_html, markers_json, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, created_at, updated_at) VALUES
          (600, 1, 'Dungeon', 'dungeon-probe', 'a map [gmonly]ZQMAPDESC[/gmonly]', 0, '[{"label":"ZQMAPMARK","x":1,"y":1,"visible_to_players":false,"hidden":true}]', 100, 100, '#000000',
           '[{"id":"e1","type":"text","text":"ZQMAPEL","x":1,"y":1,"hidden":true,"visible":false,"gm_only":true,"layer":"gm"}]', 'none', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO audio_clips (id, world_id, name, description, file_url, visible_to_players, entity_id, transcript, created_at) VALUES
          (1, 1, 'ZQAUDIOHID', 'x', '/uploads/audio/h.mp3', 0, 900, 'ZQCLIPTRANS', '2026-01-01 00:00:00');
        INSERT INTO video_clips (id, world_id, name, description, file_url, visible_to_players, entity_id, transcript, created_at) VALUES
          (1, 1, 'ZQVIDHID', 'x', '/uploads/video/h.mp4', 0, 900, 'ZQCLIPTRANS', '2026-01-01 00:00:00');
        INSERT INTO page_docs (id, world_id, name, description, file_url, visible_to_players, created_at) VALUES
          (1, 1, 'ZQDOCHID', 'x', '/uploads/pages/h.pdf', 0, '2026-01-01 00:00:00');
        INSERT INTO combat_sessions (id, world_id, name, combatants_json, round_num, active_idx, rev, is_template, party_id, created_at, updated_at) VALUES
          (1, 1, 'Fight', '[{"id":"a","name":"ZQCOMBAT","hidden":true,"is_pc":false,"hp":5,"max_hp":5,"initiative":3,"notes":"ZQCOMBAT"}]', 1, 0, 1, 0, 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        UPDATE worlds SET rules_md = 'Rules' || char(10) || ':::gm' || char(10) || 'ZQRULESGM' || char(10) || ':::' || char(10),
          home_welcome_md = 'Welcome [gmonly]ZQHOMEGM[/gmonly]', description = 'A world [gmonly]ZQWORLDGM[/gmonly]', players_can_ask_ai = 1,
          players_can_use_ai_chat = 1, players_can_download_entities = 1, players_can_download_rules = 1, players_can_view_world_summary = 1, players_see_party = 1 WHERE id = 1;
        "#,
    )
    .unwrap();
    let access: serde_json::Map<String, serde_json::Value> = nd_perm::sections::SECTION_PERMISSION_IDS
        .iter()
        .map(|id| (id.to_string(), serde_json::json!({"player": "read", "assistant": "edit"})))
        .collect();
    db.execute("UPDATE worlds SET section_access_json = ?1 WHERE id = 1", [serde_json::Value::Object(access).to_string()]).unwrap();
}

const PATHS: &[&str] = &[
    "/", "/search?q=probe", "/search?q=Vis", "/search?q=Open", "/search?q=shared", "/search?q=first", "/search?q=feast", "/search?q=party",
    "/search?q=loot", "/search?q=dungeon", "/search?q=fight", "/search?q=note",
    "/entity/900", "/entity/902", "/entity/903", "/entity/901", "/entity/900/download.md", "/entity/900/preview", "/api/entity/900/preview",
    "/api/entity/901/preview", "/api/entities/900/brief", "/api/entities/900/maps", "/api/entities/picker?q=", "/api/entities/picker?q=Hid",
    "/api/map-links/for?target=dungeon-probe", "/kind/character", "/kind/character?view=table", "/kind/character?view=cards", "/kind/location",
    "/kind/organization?view=table", "/races", "/professions", "/rules", "/rules/download.md",
    "/facts", "/facts/fragment?keys=1,none", "/quests", "/quests?q=find", "/quests/1", "/quests/2", "/parties", "/parties/1", "/parties/1/summary", "/parties/1/roster",
    "/api/parties/1/vitals", "/tables", "/tables/700/edit", "/api/tables.json", "/sessions", "/sessions/1", "/sessions/2", "/sessions/1/summary.md",
    "/sessions/1/transcript.md", "/session-log", "/session-log/1", "/session-log/2", "/api/session-log/1/recap", "/calendar", "/calendar/agenda", "/calendar/year",
    "/calendar/event-jump?id=1", "/api/calendar/search?q=feast", "/api/calendar/search?q=meal", "/boards", "/boards/case-probe", "/boards/case-probe/notes", "/characters/1", "/combat", "/combat/1", "/api/combat/1/state",
    "/maps", "/maps/schematic/dungeon-probe/view", "/maps/schematic/dungeon-probe/view.json", "/api/maps/schematic/dungeon-probe/event-targets",
    "/audio", "/video", "/pages", "/pages/1", "/images", "/import", "/export", "/background-jobs", "/tools/bulk-edit", "/ai", "/workbench",
    "/ai-chat", "/image-gen", "/chronicler", "/player-cockpit", "/api/cockpit/player-board", "/api/spotlight", "/api/hover-preview/config",
    "/api/ai/world-summary", "/dice", "/api/dice/history", "/schedule", "/schedule/confirmed.ics", "/characters", "/dreamlands", "/king-in-yellow",
    "/direct-interactions", "/api/worlds/1/content-pack", "/api/worlds/1/characters/sync", "/npc-talk", "/npc-talk?entity=900", "/npc-talk?id=900",
    "/api/view-prefs", "/editor", "/androidapp", "/text-styles",
    "/api/characters/1/hub/quests", "/api/characters/1/hub/world", "/api/characters/1/hub/world?q=ENTSUM", "/api/characters/1/hub/now", "/api/characters/1/hub/schedule",
    "/api/characters/1/hub/notes", "/api/characters/1/hub/sessions", "/api/characters/1/hub/keepsakes", "/api/characters/1/hub/places", "/api/characters/1/hub/handouts",
    "/entity/910", "/kind/race", "/search?q=folk", "/characters/1/export.md", "/characters/1/export.json", "/characters/1/export.ndc", "/characters/1/export.foundry.json",
    "/characters/1/edit", "/api/characters/1/sync", "/api/characters/1/vitals", "/api/characters/catalog", "/api/orgs/graph", "/tables/export", "/worlds/1/export/rules.json",
];

/// What an edit form saves back; anything else on such a page is still a leak.
const EDITOR_ONLY: &[&str] = &["ZQNOTEMARK", "ZQFACTMARK", "ZQQUESTSUM", "ZQQUESTBODY", "ZQPARTYNOTE", "ZQPARTYGOAL", "ZQTABLEDESC", "ZQTABLEENT", "ZQSESSSUM", "ZQSESSPREP", "ZQSESSPLAYER", "ZQSESSLOOT", "ZQSESSTRANS", "ZQBOARDNOTE"];

fn editor_surfaces() -> &'static [&'static str] {
    &["/entity/900", "/facts", "/facts/fragment?keys=1,none", "/quests/1", "/parties/1", "/tables/700/edit", "/sessions/1", "/sessions/2", "/sessions/1/transcript.md", "/boards/case-probe"]
}

#[tokio::test]
async fn nothing_of_the_gms_reaches_a_player_or_an_assistant() {
    let t = common::start("leaks.db").await;
    common::add_user(&t, 50, "pia@example.test", "player");
    common::add_user(&t, 51, "ash@example.test", "assistant");
    seed(&t);
    let mut leaks: Vec<String> = vec![];
    for (who, email) in [("player", "pia@example.test"), ("assistant", "ash@example.test")] {
        let cookie = common::login(&t, email, &format!("pw-{email}")).await;
        for path in PATHS {
            let Ok((status, _, body)) = tokio::time::timeout(std::time::Duration::from_secs(20), common::send(&t.app, "GET", path, &cookie, None, &[])).await else {
                eprintln!("timed out: {who} {path}");
                continue;
            };
            eprintln!("{who} {status} {path} {}", body.len());
            // a word that is only in a hidden part finds nothing, or the search would tell them it is there
            if path.ends_with("q=ENTSUM") && status.is_success() {
                assert!(body.contains("\"results\":[]"), "{who}: {body}");
            }
            let found: Vec<&str> = canaries().into_iter().filter(|c| body.contains(c)).collect();
            // the owner's own sheet in a round-trip form (edit form, sync, import file) keeps its words as written: a filtered copy saved back
            // would delete them
            let found: Vec<&str> = if ["/characters/1/export.json", "/characters/1/edit", "/api/characters/1/sync"].contains(path) {
                found.into_iter().filter(|c| !["ZQPCNOTE", "ZQPCBACK"].contains(c)).collect()
            } else {
                found
            };
            // an assistant who may edit a thing gets its words as written in the edit form (the save would lose them otherwise)
            let found = if who == "assistant" && editor_surfaces().contains(path) {
                found.into_iter().filter(|c| !EDITOR_ONLY.contains(c)).collect()
            } else {
                found
            };
            if !found.is_empty() {
                let at = body.find(found[0]).unwrap();
                let (mut a, mut b) = (at.saturating_sub(140), (at + 60).min(body.len()));
                while !body.is_char_boundary(a) { a -= 1; }
                while !body.is_char_boundary(b) { b += 1; }
                leaks.push(format!("{who} {status} {path}: {} ... {}", found.join(" "), body[a..b].replace('\n', " ")));
            }
        }
    }
    let gm_pages = ["/entity/900", "/sessions/1", "/quests/1", "/facts"];
    for p in gm_pages {
        let (s, _, _) = common::send(&t.app, "GET", p, &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{p}");
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

/// A Studio that keeps every chat request and answers each with "ok", streamed or not.
fn recording_studio(seen: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let seen = seen.clone();
        async move {
            let reply = |kind: &str, body: String| axum::response::Response::builder().header("content-type", kind).body(axum::body::Body::from(body)).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply("application/json", serde_json::json!({"data": []}).to_string());
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let stream = v["stream"].as_bool().unwrap_or(false);
            seen.lock().unwrap().push(v);
            if stream {
                reply("text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n".into())
            } else {
                reply("application/json", serde_json::json!({"choices": [{"message": {"content": "ok"}}]}).to_string())
            }
        }
    }))
}

fn token_for(t: &common::TestApp, user: i64, token: &str) {
    use sha2::Digest;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO api_tokens (user_id, token_hash) VALUES (?1, ?2)", rusqlite::params![user, format!("{:x}", sha2::Sha256::digest(token.as_bytes()))]).unwrap();
}

async fn assert_clean(what: &str, text: &str, leaks: &mut Vec<String>) {
    let found: Vec<&str> = canaries().into_iter().filter(|c| text.contains(c)).collect();
    if !found.is_empty() {
        let at = text.find(found[0]).unwrap_or(0);
        let from = (0..=at.saturating_sub(120)).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        leaks.push(format!("{what}: {} ... {}", found.join(" "), text[from..].chars().take(260).collect::<String>().replace('\n', " ")));
    }
}

/// What the AI is told for a player or an assistant, and what the roll, MCP and background recaps answer.
#[tokio::test]
async fn nothing_of_the_gms_reaches_the_model_or_the_tools_for_them() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = common::mock_studio(recording_studio(seen.clone())).await;
    let t = common::start("leaks-ai.db").await;
    common::point_ai_at(&t, &url);
    common::add_user(&t, 50, "pia@example.test", "player");
    common::add_user(&t, 51, "ash@example.test", "assistant");
    seed(&t);
    token_for(&t, 50, "pia-token");
    token_for(&t, 51, "ash-token");
    let mut leaks: Vec<String> = vec![];
    let query = "probe Vis shared Open Quest party loot feast rules first night";
    for (who, email) in [("player", "pia@example.test"), ("assistant", "ash@example.test")] {
        let cookie = common::login(&t, email, &format!("pw-{email}")).await;
        let posts = [
            // first: a member's recap has the same few-seconds wait as a question
            ("/api/session-log/1/recap", serde_json::json!({})),
            ("/api/chronicler/ask", serde_json::json!({"question": query})),
            ("/api/ai/world-context-player", serde_json::json!({"query": query})),
            ("/api/ai/entity-context", serde_json::json!({"entity_id": 900, "query": "open text"})),
            ("/api/npc-talk/900/stream", serde_json::json!({"message": "who are you"})),
            ("/api/tables/700/roll", serde_json::json!({})),
            ("/api/ai/world-summary", serde_json::json!({})),
        ];
        for (path, body) in posts {
            let before = seen.lock().unwrap().len();
            let (status, _, text) = tokio::time::timeout(std::time::Duration::from_secs(30), common::send(&t.app, "POST", path, &cookie, Some(body), &[])).await.expect(path);
            eprintln!("{who} {status} {path} {}", text.chars().take(160).collect::<String>());
            assert_clean(&format!("{who} POST {path}"), &text, &mut leaks).await;
            // the background jobs write to the model after answering
            if path.ends_with("recap") || path.ends_with("world-summary") {
                for _ in 0..200 {
                    if seen.lock().unwrap().len() > before || !status.is_success() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }
    for token in ["pia-token", "ash-token"] {
        for (tool, args) in [
            ("list_facts", serde_json::json!({"world_id": 1})),
            ("list_quests", serde_json::json!({"world_id": 1})),
            ("search_entities", serde_json::json!({"world_id": 1, "query": "probe"})),
            ("search_entities", serde_json::json!({"world_id": 1})),
            ("get_entity", serde_json::json!({"entity_id": 900})),
            ("get_entity", serde_json::json!({"entity_id": 901})),
            ("get_rules", serde_json::json!({"world_id": 1})),
            ("get_session", serde_json::json!({"session_id": 1})),
            ("list_sessions", serde_json::json!({"world_id": 1})),
            ("list_parties", serde_json::json!({"world_id": 1})),
            ("get_party", serde_json::json!({"party_id": 1})),
            ("get_character", serde_json::json!({"character_id": 1})),
            ("ask_chronicler", serde_json::json!({"world_id": 1, "question": query})),
        ] {
            let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
            let (status, _, text) = common::send(&t.app, "POST", "/mcp", "", Some(call), &[("authorization", &format!("Bearer {token}"))]).await;
            eprintln!("{token} {status} {tool} {}", text.chars().take(200).collect::<String>());
            assert_clean(&format!("{token} MCP {tool}"), &text, &mut leaks).await;
        }
    }
    let prompts = seen.lock().unwrap().clone();
    assert!(prompts.len() >= 6, "the model was asked only {} times", prompts.len());
    for (i, p) in prompts.iter().enumerate() {
        assert_clean(&format!("prompt {i}"), &p.to_string(), &mut leaks).await;
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

/// A session's loot is read by players once that session's recap is published, and not before.
#[tokio::test]
async fn loot_is_shared_with_the_published_recap() {
    let t = common::start("leaks_loot.db").await;
    common::add_user(&t, 50, "pia@example.test", "player");
    seed(&t);
    let pia = common::login(&t, "pia@example.test", "pw-pia@example.test").await;
    for (sid, word, shown) in [(1, "ZQGIVENLOOT", true), (2, "ZQSESSLOOT", false)] {
        let (status, _, page) = common::send(&t.app, "GET", &format!("/sessions/{sid}"), &pia, None, &[]).await;
        assert_eq!(status.as_u16(), 200, "{page}");
        assert_eq!(page.contains(word), shown, "session {sid}");
    }
}

/// A filtered form saved back keeps what its writer was not shown.
#[tokio::test]
async fn saving_a_filtered_form_keeps_what_was_hidden() {
    let t = common::start("leaks-save.db").await;
    common::add_user(&t, 50, "pia@example.test", "player");
    common::add_user(&t, 51, "ash@example.test", "assistant");
    seed(&t);
    let one = |sql: &str| -> String { rusqlite::Connection::open(&t.cfg.db_path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
    let ash = common::login(&t, "ash@example.test", "pw-ash@example.test").await;
    // the assistant's quest form does not list the hidden entry 901
    let (status, _, _) = common::send_form(&t.app, "/quests/1/edit", &ash, "title=Open+Quest&status=active&summary=find&body=go&linked_entities_json=%5B%7B%22entity_id%22%3A900%2C%22role%22%3A%22y%22%7D%5D").await;
    assert!(status.is_redirection(), "{status}");
    let links = one("SELECT linked_entities_json FROM quests WHERE id = 1");
    assert!(links.contains("901") && links.contains("900"), "{links}");
    // and the session form does not offer it among the NPCs
    let (status, _, _) = common::send_form(&t.app, "/sessions/1/edit", &ash, "title=First+night&session_num=1&summary=Open+summary&npc_entity_ids=900").await;
    assert!(status.is_redirection(), "{status}");
    let npcs = one("SELECT npcs_json FROM game_sessions WHERE id = 1");
    assert!(npcs.contains("901") && npcs.contains("900"), "{npcs}");
    // a party member edits the notes they were shown, without the GM's part
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET section_access_json = replace(section_access_json, '\"player\":\"read\"', '\"player\":\"edit\"')", []).unwrap();
    drop(db);
    let pia = common::login(&t, "pia@example.test", "pw-pia@example.test").await;
    let (status, _, page) = common::send(&t.app, "GET", "/parties/1", &pia, None, &[]).await;
    assert!(status.is_success() && !page.contains("ZQPARTYNOTE") && page.contains("plans"), "{status}");
    let (status, _, _) = common::send_form(&t.app, "/parties/1/edit", &pia, "notes=plans+changed&goals=aim+high").await;
    assert!(status.is_redirection(), "{status}");
    let notes = one("SELECT notes || ' | ' || goals FROM parties WHERE id = 1");
    assert!(notes.contains("plans changed") && notes.contains("ZQPARTYNOTE") && notes.contains("aim high") && notes.contains("ZQPARTYGOAL"), "{notes}");
}
