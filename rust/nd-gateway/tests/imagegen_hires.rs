//! Highres fix on Unsloth Studio: Studio generates at the asked size only, so the second pass (the upscaled picture back through img2img at the
//! target size) and the plain upscale factor are done by the gateway. The saved picture must have the target size, not the base one.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 255) as u8, (y % 255) as u8, 90]));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

#[tokio::test]
async fn highres_fix_and_upscale_factor_make_the_bigger_picture() {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    // a fake Studio: generate answers with a picture of the size asked for, the file route serves it
    let sizes: Arc<Mutex<Vec<(u32, u32)>>> = Arc::new(Mutex::new(vec![]));
    let z2 = sizes.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (s, z) = (s2.clone(), z2.clone());
        async move {
            let path = req.uri().path().to_string();
            if path.ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"data": [{"id": "m"}]}).to_string())).unwrap();
            }
            if path == "/api/inference/images/generate" {
                let body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 64 << 20).await.unwrap()).unwrap_or(Value::Null);
                // a model family without img2img (krea-2): Studio refuses any request with an init image
                if body.get("init_image").is_some() && body["prompt"].as_str() == Some("a krea gate") {
                    return axum::response::Response::builder().status(400).header("content-type", "application/json")
                        .body(Body::from(json!({"detail": "img2img is not supported for the 'krea-2' model family."}).to_string())).unwrap();
                }
                let (w, h) = (body["width"].as_u64().unwrap_or(0) as u32, body["height"].as_u64().unwrap_or(0) as u32);
                let mut light = body.clone();
                if light.get("init_image").is_some() { light["init_image"] = json!("(data)"); }
                s.lock().unwrap().push(light);
                z.lock().unwrap().push((w, h));
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"images": [{"url": format!("/api/files/{w}x{h}.png")}]}).to_string())).unwrap();
            }
            if let Some(name) = path.strip_prefix("/api/files/") {
                let dims: Vec<u32> = name.trim_end_matches(".png").split('x').filter_map(|n| n.parse().ok()).collect();
                return axum::response::Response::builder().header("content-type", "image/png").body(Body::from(png(dims[0], dims[1]))).unwrap();
            }
            axum::response::Response::builder().status(404).body(Body::empty()).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    std::env::set_var("UNSLOTH_IMAGE_MODEL", "test-image-model");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("img.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'm'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'm')", [&url]).unwrap();
    }
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let run = |body: Value| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().method("POST").uri("/api/ai/imagegen/jobs").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm).body(Body::from(body.to_string())).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null);
            assert_eq!(status, StatusCode::OK, "{v}");
            let id = v["job_id"].as_i64().unwrap();
            for _ in 0..200 {
                let req = Request::builder().uri(format!("/api/ai/imagegen/jobs/{id}")).header(header::COOKIE, &gm).body(Body::empty()).unwrap();
                let j: Value = serde_json::from_slice(&to_bytes(app.clone().oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null);
                if matches!(j["status"].as_str(), Some("done") | Some("error")) {
                    return j;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("the image job did not finish");
        }
    };
    let saved_size = |j: &Value| -> (u32, u32) {
        let u = j["result_urls"][0].as_str().or_else(|| j["urls"][0].as_str()).unwrap_or_else(|| panic!("no picture: {j}")).to_string();
        let path = dir.path().join("uploads").join(u.trim_start_matches("/uploads/"));
        image::image_dimensions(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
    };

    // Highres fix: a base pass at 64x64, then a second pass at 128x128 whose init image is the base picture and whose strength is the Highres denoise
    let j = run(json!({"prompt": "a gate", "width": 64, "height": 64, "steps": 12, "model": "test-image-model", "hiresfix": true, "hireswidth": 128, "hiresheight": 128, "hiresdenoisestrength": 0.4, "hiressteps": 7})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(saved_size(&j), (128, 128), "the saved picture is the upscaled one: {j}");
    assert_eq!(j["meta"][0]["executed"], "img2img", "a real second pass is reported as such: {j}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!((seen[0]["width"].as_u64(), seen[0].get("init_image").is_none()), (Some(64), true), "the base pass: {}", seen[0]);
    assert_eq!((seen[1]["width"].as_u64(), seen[1]["init_image"].as_str(), seen[1]["strength"].as_f64(), seen[1]["steps"].as_i64()), (Some(128), Some("(data)"), Some(0.4), Some(7)), "the Highres pass: {}", seen[1]);

    // without Highres fix: one pass, base size
    let j = run(json!({"prompt": "a gate", "width": 64, "height": 64, "model": "test-image-model"})).await;
    assert_eq!(saved_size(&j), (64, 64), "{j}");
    assert_eq!(seen_len(&sizes), 3, "one more pass only");

    // a model family that cannot do img2img: the picture is still enlarged to the target (not a failed job)
    let j = run(json!({"prompt": "a krea gate", "width": 64, "height": 64, "model": "test-image-model", "hiresfix": true, "hireswidth": 128, "hiresheight": 96})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(saved_size(&j), (128, 96), "enlarged here when Studio has no img2img: {j}");
    assert_eq!(j["meta"][0]["executed"], "local-resize", "the fallback is reported honestly: {j}");
    assert!(j["meta"][0]["fallback_reason"].as_str().unwrap_or("").contains("img2img"), "{j}");
    assert_eq!(seen_len(&sizes), 4, "only the base pass was generated (the img2img request was refused)");

    // a plain upscale factor scales the picture (no second pass)
    let j = run(json!({"prompt": "a gate", "width": 64, "height": 64, "model": "test-image-model", "upscale_factor": 2.0})).await;
    assert_eq!(saved_size(&j), (128, 128), "{j}");
    assert_eq!(seen_len(&sizes), 5, "the upscale factor needs no second pass: one generation");
}

fn seen_len(s: &Arc<Mutex<Vec<(u32, u32)>>>) -> usize {
    s.lock().unwrap().len()
}
