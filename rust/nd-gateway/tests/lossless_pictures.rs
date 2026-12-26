//! "Lossless" for new pictures (docs/COMPRESSION_PLAN.md, pass 5): the default of a new install, and only an offer for an existing one.
mod common;

use axum::http::StatusCode;
use common::{add_user, login, send, send_form, start, TestApp};

fn chosen(t: &TestApp) -> Option<String> {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.query_row("SELECT static_format FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap()
}

async fn settings(t: &TestApp) -> String {
    let (s, _, body) = send(&t.app, "GET", "/settings", &t.gm, None, &[("accept", "text/html")]).await;
    assert_eq!(s, StatusCode::OK);
    body
}

#[tokio::test]
async fn a_new_install_is_lossless() {
    let t = start("lossless_new.db").await;
    assert_eq!(chosen(&t).as_deref(), Some("lossless"));
    let page = settings(&t).await;
    assert!(!page.contains("id=\"lossless-offer\""));
    assert!(page.contains("value=\"lossless\" selected"));
    assert!(page.contains("Same quality: a PNG is saved as lossless WebP with exactly the same pixels when that is smaller, and the PNG file is not kept."));
}

#[tokio::test]
async fn an_existing_install_keeps_its_choice_until_the_gm_answers_the_offer() {
    for (answer, expected) in [("keep", "avif"), ("switch", "lossless")] {
        let t = start(&format!("lossless_{answer}.db")).await;
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE app_settings SET static_format = 'avif'", []).unwrap();
        assert!(settings(&t).await.contains("id=\"lossless-offer\""));
        assert_eq!(chosen(&t).as_deref(), Some("avif"), "looking changes nothing");

        add_user(&t, 2, "player@example.test", "player");
        let player = login(&t, "player@example.test", "pw-player@example.test").await;
        let (s, _, _) = send_form(&t.app, "/settings/lossless-offer", &player, "choice=switch").await;
        assert!(s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED, "{s}");
        assert_eq!(chosen(&t).as_deref(), Some("avif"));

        let (s, _, body) = send_form(&t.app, "/settings/lossless-offer", &t.gm, &format!("choice={answer}")).await;
        assert!(s.is_redirection(), "{s} {body}");
        assert_eq!(chosen(&t).as_deref(), Some(expected));
        assert!(!settings(&t).await.contains("id=\"lossless-offer\""), "asked once");
    }
}
