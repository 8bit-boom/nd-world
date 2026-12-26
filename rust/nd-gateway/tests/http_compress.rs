//! Compression of the real server's answers (docs/COMPRESSION_PLAN.md, pass 6). The rules themselves are tested in `compress`.
mod common;

use axum::body::Body;
use axum::http::{Request, Response};
use common::{start, TestApp};
use std::io::Read;
use tower::ServiceExt;

async fn ask(t: &TestApp, path: &str, accept: &str) -> Response<Body> {
    let mut req = Request::builder().uri(path).header("cookie", &t.gm);
    if !accept.is_empty() {
        req = req.header("accept-encoding", accept);
    }
    t.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

async fn body(r: Response<Body>) -> Vec<u8> {
    axum::body::to_bytes(r.into_body(), 20_000_000).await.unwrap().to_vec()
}

#[tokio::test]
async fn api_answers_are_smaller_and_read_the_same() {
    let t = start("http_compress.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    for n in 0..300 {
        db.execute("INSERT INTO entities (world_id, kind, name, summary) VALUES (1, 'npc', ?1, 'A dock worker who knows the tides and the people who ask about them.')", [format!("Person {n}")]).unwrap();
    }
    for n in 0..40 {
        let file = t.dir.path().join(format!("uploads/portraits/a picture number {n}.png"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, vec![7u8; 100 + n / 2]).unwrap();
    }
    let mut sizes = vec![];
    for path in ["/api/space", "/api/space/duplicates", "/api/space/unused"] {
        let plain = ask(&t, path, "").await;
        assert_eq!(plain.status(), 200, "{path}");
        assert!(!plain.headers().contains_key("content-encoding"));
        let plain = body(plain).await;
        let packed = ask(&t, path, "gzip, br").await;
        assert!(packed.headers().contains_key("content-encoding"), "{path} {} {:?}", plain.len(), packed.headers());
        let packed = body(packed).await;
        let mut out = vec![];
        brotli::Decompressor::new(&packed[..], 4096).read_to_end(&mut out).unwrap();
        assert_eq!(out, plain, "{path}");
        sizes.push((path, plain.len(), packed.len()));
    }
    println!("sizes: {sizes:?}");
    assert!(sizes.iter().all(|(_, plain, packed)| packed * 2 < *plain), "{sizes:?}");
    // an answer with a validator keeps its bytes, so that "not modified" goes on working
    let picker = ask(&t, "/api/entities/picker", "gzip, br").await;
    assert!(picker.headers().contains_key("etag") && !picker.headers().contains_key("content-encoding"));
    // what holds secrets stays plain
    for path in ["/api/backups/auto", "/settings", "/api/tokens"] {
        let r = ask(&t, path, "br").await;
        assert!(!r.headers().get("content-encoding").is_some_and(|v| v == "br"), "{path}");
    }
}
