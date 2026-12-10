mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn a_hero_banner_on_every_page_does_not_break_the_world() {
    let t = common::start("hero.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE worlds SET hero_style='everywhere' WHERE id=1", []).unwrap();
    }
    let (status, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("class=\"hero"), "home page shows the hero");
    let (status, _, body) = common::send(&t.app, "GET", "/search?q=x", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("class=\"hero"), "search page shows the hero");
    common::add_user(&t, 50, "p@example.test", "player");
    let cookie = common::login(&t, "p@example.test", "pw-p@example.test").await;
    let (status, _, _) = common::send(&t.app, "GET", "/", &cookie, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
}
