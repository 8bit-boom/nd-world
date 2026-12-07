//! Uploading an image LoRA to the folder Unsloth Studio reads (UNSLOTH_LORA_DIR): direct and chunked, name cleaning, a sidecar for the family and default strength,
//! no overwriting, only .safetensors / .gguf, GM only, and a clear message when the folder is not shared with the gateway.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

fn multipart(fields: &[(&str, &str)], file: Option<(&str, &[u8])>) -> (String, Vec<u8>) {
    let b = "ndtestboundary";
    let mut out = Vec::new();
    for (k, v) in fields {
        out.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").into_bytes());
    }
    if let Some((name, bytes)) = file {
        out.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes());
        out.extend(bytes);
        out.extend(b"\r\n");
    }
    out.extend(format!("--{b}--\r\n").into_bytes());
    (format!("multipart/form-data; boundary={b}"), out)
}

#[tokio::test]
async fn a_lora_can_be_uploaded_into_studios_folder() {
    let dir = tempfile::tempdir().unwrap();
    let lora_dir = dir.path().join("studio-loras");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    std::env::remove_var("UNSLOTH_LORA_DIR");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("lora.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let post = |path: &str, ct: String, body: Vec<u8>, cookie: Option<String>| {
        let app = app.clone();
        let path = path.to_string();
        async move {
            let mut rb = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, ct).header(header::CONTENT_LENGTH, body.len());
            if let Some(c) = cookie { rb = rb.header(header::COOKIE, c); }
            let resp = app.oneshot(rb.body(Body::from(body)).unwrap()).await.unwrap();
            let status = resp.status();
            (status, serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
        }
    };
    let direct = |name: &str, bytes: &[u8], extra: &[(&str, &str)]| {
        let (ct, body) = multipart(extra, Some((name, bytes)));
        post("/api/ai/imagegen/loras/upload/direct", ct, body, Some(gm.clone()))
    };

    // the folder is not shared with the gateway: it says what to do
    let (s, b) = direct("a.safetensors", b"x", &[]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{s} {b}");
    assert!(b["detail"].as_str().unwrap_or("").contains("UNSLOTH_LORA_DIR"), "{b}");

    std::env::set_var("UNSLOTH_LORA_DIR", &lora_dir);
    // a direct upload: the name is cleaned, a sidecar carries the family and default strength
    let (s, b) = direct("My LoRA (v2)!.safetensors", b"weights", &[("family", "krea-2"), ("weight_default", "0.8")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!((b["id"].as_str(), b["file"].as_str(), b["weight_default"].as_f64()), (Some("My_LoRA__v2__"), Some("My_LoRA__v2__.safetensors"), Some(0.8)), "{b}");
    assert_eq!(std::fs::read(lora_dir.join("My_LoRA__v2__.safetensors")).unwrap(), b"weights");
    let side: Value = serde_json::from_slice(&std::fs::read(lora_dir.join("My_LoRA__v2__.json")).unwrap()).unwrap();
    assert_eq!((side["kind"].as_str(), side["family"].as_str(), side["weight_default"].as_f64()), (Some("diffusion-lora"), Some("krea-2"), Some(0.8)), "{side}");

    // never over an existing one; only LoRA formats
    let (s, b) = direct("My LoRA (v2)!.safetensors", b"other", &[]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(std::fs::read(lora_dir.join("My_LoRA__v2__.safetensors")).unwrap(), b"weights", "the first one is untouched");
    let (s, _) = direct("virus.exe", b"x", &[]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = direct("../../etc/evil.safetensors", b"x", &[]).await;
    assert_eq!(s, StatusCode::OK, "a path in the name is cut to the file name");
    assert!(lora_dir.join("evil.safetensors").exists() && !dir.path().join("etc").exists());

    // a chunked upload: parts, then the reassembly
    for (i, part) in [b"AAAA".as_slice(), b"BBBB".as_slice()].iter().enumerate() {
        let (ct, body) = multipart(&[("upload_id", "0123456789abcdef0123456789abcdef"), ("chunk_index", &i.to_string())], Some(("big.safetensors", part)));
        let (s, b) = post("/api/ai/imagegen/loras/upload/chunk", ct, body, Some(gm.clone())).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let (s, b) = post("/api/ai/imagegen/loras/upload/complete", "application/x-www-form-urlencoded".into(),
        b"upload_id=0123456789abcdef0123456789abcdef&filename=big.safetensors&total_chunks=2&family=sdxl&weight_default=1".to_vec(), Some(gm.clone())).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(std::fs::read(lora_dir.join("big.safetensors")).unwrap(), b"AAAABBBB");
    assert!(lora_dir.join("big.json").exists());

    // GM only
    let (ct, body) = multipart(&[], Some(("x.safetensors", b"x")));
    let (s, _) = post("/api/ai/imagegen/loras/upload/direct", ct, body, None).await;
    assert!(!s.is_success(), "{s}");
    let _ = json!({});
}
