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


fn data_url(w: u32, h: u32) -> String {
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png(w, h)))
}
fn dims_of(url: &str) -> Option<(u32, u32)> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(url.split_once(',')?.1).ok()?;
    image::load_from_memory(&bytes).ok().map(|i| (i.width(), i.height()))
}

#[tokio::test]
async fn the_images_workflows_reach_studio_as_its_own_fields() {
    // a fake Studio that records each generate request (the pictures in it reduced to their sizes) and has the Hires control
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let lora_ok = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let lo2 = lora_ok.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (s, lo) = (s2.clone(), lo2.clone());
        async move {
            let path = req.uri().path().to_string();
            if path.ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"data": [{"id": "m"}]}).to_string())).unwrap();
            }
            if path == "/api/models/diffusion-loras" {
                s.lock().unwrap().push(json!({"lora_query": req.uri().query()}));
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"loras": [
                    {"id": "krea/Krea-2-LoRA-retroanime", "display_name": "Retro anime", "source": "hub", "weight_default": 0.8},
                    {"id": "my-character", "display_name": "My character", "source": "local", "weight_default": 1.0}], "loras_dir": "/opt/unsloth-studio/loras/diffusion"}).to_string())).unwrap();
            }
            if path == "/api/inference/images/status" {
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"loaded": true, "family": "krea-2", "supports_lora": lo.load(std::sync::atomic::Ordering::SeqCst), "lora_unavailable_reason": "this quantised build has no adapters", "hires": {"upscalers": [], "default_upscaler": "latent"},
                    "samplers": [{"id": "default", "schedule_types": []}, {"id": "euler_a", "label": "Euler a", "schedule_types": ["automatic", "karras"]}],
                    "sd_controls": {"clip_skip": {"min": 1, "max": 2, "default": 2}, "cfg_rescale": {"min": 0, "max": 1}, "variation_seed": true}}).to_string())).unwrap();
            }
            if path == "/api/inference/images/generate-progress" {
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"active": true, "step": 5, "total_steps": 10, "fraction": 0.5, "eta_seconds": 4.2, "phase": "denoise", "preview": "data:image/jpeg;base64,AAAA"}).to_string())).unwrap();
            }
            if path == "/api/inference/images/generate/cancel" {
                s.lock().unwrap().push(json!({"cancelled": true}));
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from("{}")).unwrap();
            }
            if path == "/api/inference/images/generate" {
                let mut body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 64 << 20).await.unwrap()).unwrap_or(Value::Null);
                if body["prompt"].as_str() == Some("slow") { tokio::time::sleep(std::time::Duration::from_millis(2500)).await; }
                for k in ["init_image", "mask_image"] {
                    if let Some(u) = body.get(k).and_then(|v| v.as_str()) { let d = dims_of(u); body[k] = json!({"w": d.map(|x| x.0), "h": d.map(|x| x.1)}); }
                }
                if let Some(a) = body.get("reference_images").and_then(|v| v.as_array()) { body["reference_images"] = json!(a.len()); }
                s.lock().unwrap().push(body);
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"images": [{"url": "/api/files/64x64.png", "seed": 4242, "generation_seconds": 3.5, "width": 64, "height": 64}]}).to_string())).unwrap();
            }
            if path.starts_with("/api/files/") {
                return axum::response::Response::builder().header("content-type", "image/png").body(Body::from(png(64, 64))).unwrap();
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
    let last = || seen.lock().unwrap().last().cloned().unwrap();

    // Create + Highres fix: Studio's own Hires control (one request, no second pass of ours)
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "hiresfix": true, "hireswidth": 128, "hiresheight": 128, "hiresdenoisestrength": 0.4, "hiressteps": 7})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!((j["meta"][0]["seed"].as_i64(), j["meta"][0]["seconds"].as_f64(), j["meta"][0]["width"].as_i64()), (Some(4242), Some(3.5), Some(64)), "the seed Studio really used comes back with the job: {j}");
    assert_eq!((last()["hires"]["scale"].as_f64(), last()["hires"]["denoise"].as_f64(), last()["hires"]["steps"].as_i64()), (Some(2.0), Some(0.4), Some(7)), "{}", last());

    // Transform: the source picture and its strength (a data URL, as the page sends it)
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "mode": "transform", "init_image": data_url(80, 60), "init_strength": 0.55})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!((last()["init_image"]["w"].as_u64(), last()["strength"].as_f64(), last().get("workflow").is_none()), (Some(80), Some(0.55), true), "{}", last());

    // Edit: an instruction over the source plus reference pictures; no size is sent (Studio keeps Image 1's)
    let j = run(json!({"prompt": "make it night", "width": 64, "height": 64, "model": "test-image-model", "mode": "edit", "init_image": data_url(80, 60), "reference_images": format!("{}\n{}", data_url(30, 30), data_url(40, 40))})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!((last()["workflow"].as_str(), last()["reference_images"].as_u64(), last().get("width").is_none()), (Some("edit"), Some(2), true), "{}", last());

    // Inpaint: the mask (resized to the source), strength, blur and the only-masked option
    let j = run(json!({"prompt": "a door", "width": 64, "height": 64, "model": "test-image-model", "mode": "inpaint", "init_image": data_url(300, 260), "mask_image": data_url(60, 40), "mask_blur": 6, "inpaint_only_masked": true, "inpaint_padding": 48})).await;
    assert_eq!(j["status"], "done", "{j}");
    let r = last();
    assert_eq!((r["mask_image"]["w"].as_u64(), r["mask_image"]["h"].as_u64(), r["strength"].as_f64(), r["mask_blur"].as_i64(), r["inpaint_only_masked"].as_bool(), r["inpaint_padding"].as_i64()), (Some(300), Some(260), Some(0.6), Some(6), Some(true), Some(48)), "{r}");
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(304), Some(272)), "sizes in multiples of 16: {r}");
    let j = run(json!({"prompt": "a door", "model": "test-image-model", "mode": "inpaint", "init_image": data_url(300, 200)})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("needs a mask"), "{j}");

    // Extend: the canvas grows by what was asked (rounded up to 16) and the mask covers the new margin; it runs as Studio's outpaint
    let j = run(json!({"prompt": "more", "model": "test-image-model", "mode": "extend", "init_image": data_url(256, 256), "extend_right": 120, "extend_top": 40})).await;
    assert_eq!(j["status"], "done", "{j}");
    let r = last();
    assert_eq!(r["workflow"], "outpaint");
    assert_eq!((r["init_image"]["w"].as_u64(), r["init_image"]["h"].as_u64()), (Some(384), Some(304)), "256+120 -> 384, 256+40 -> 304: {r}");
    assert_eq!((r["mask_image"]["w"].as_u64(), r["mask_image"]["h"].as_u64(), r["width"].as_u64(), r["height"].as_u64()), (Some(384), Some(304), Some(384), Some(304)), "{r}");
    let j = run(json!({"prompt": "more", "model": "test-image-model", "mode": "extend", "init_image": data_url(256, 256)})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("at least one side"), "{j}");

    // Upscale: the factor and the model upscaler
    let j = run(json!({"prompt": "p", "model": "test-image-model", "mode": "upscale", "init_image": data_url(256, 256), "upscale_factor": 2.0, "upscale_model": "esrgan-x2"})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!((last()["upscale"].as_f64(), last()["upscale_model"].as_str()), (Some(2.0), Some("esrgan-x2")), "{}", last());
    let j = run(json!({"prompt": "p", "model": "test-image-model", "mode": "upscale", "init_image": data_url(256, 256), "upscale_factor": 1.0})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("factor above 1"), "{j}");

    // Reference: the source plus references; refused without any reference, and any source-based mode without a source
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "mode": "reference", "init_image": data_url(64, 64), "reference_images": data_url(32, 32)})).await;
    assert_eq!((j["status"].as_str(), last()["workflow"].as_str(), last()["reference_images"].as_u64()), (Some("done"), Some("reference"), Some(1)), "{j}");
    let j = run(json!({"prompt": "p", "model": "test-image-model", "mode": "reference", "init_image": data_url(64, 64)})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("at least one reference"), "{j}");
    let j = run(json!({"prompt": "p", "model": "test-image-model", "mode": "edit"})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("Edit needs a source picture"), "{j}");

    // the page's sampler, noise schedule, CLIP skip, CFG rescale and variation seed reach a model that has them (and only what it lists)
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "sampler": "euler_a", "scheduler": "karras", "clip_skip": 2, "cfg_rescale": 0.7, "variation_seed": 99, "variation_strength": 0.3})).await;
    assert_eq!(j["status"], "done", "{j}");
    let r = last();
    assert_eq!((r["sampler"].as_str(), r["schedule_type"].as_str(), r["clip_skip"].as_i64(), r["cfg_rescale"].as_f64(), r["variation_seed"].as_i64(), r["variation_strength"].as_f64()), (Some("euler_a"), Some("karras"), Some(2), Some(0.7), Some(99), Some(0.3)), "{r}");
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "sampler": "heun", "scheduler": "exponential", "clip_skip": -1, "cfg_rescale": 0.0})).await;
    assert_eq!(j["status"], "done", "{j}");
    let r = last();
    assert!(r.get("sampler").is_none() && r.get("schedule_type").is_none() && r.get("clip_skip").is_none() && r.get("cfg_rescale").is_none() && r.get("variation_seed").is_none(), "a sampler the model does not list, and unset controls, are not sent: {r}");

    // the page's progress bar and sampler lists come from Studio
    let get = |path: &str| {
        let (app, gm, path) = (app.clone(), gm.clone(), path.to_string());
        async move {
            let req = Request::builder().uri(path).header(header::COOKIE, &gm).body(Body::empty()).unwrap();
            serde_json::from_slice::<Value>(&to_bytes(app.oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null)
        }
    };
    let pr = get("/api/ai/imagegen/progress").await;
    assert_eq!((pr["active"].as_bool(), pr["percent"].as_f64(), pr["step"].as_i64(), pr["eta_seconds"].as_f64(), pr["preview"].as_str()), (Some(true), Some(50.0), Some(5), Some(4.2), Some("data:image/jpeg;base64,AAAA")), "{pr}");
    let sm = get("/api/ai/imagegen/samplers-schedulers").await;
    assert_eq!((sm["samplers"].clone(), sm["schedulers"].clone(), sm["from"].as_str()), (json!(["default", "euler_a"]), json!(["automatic", "karras"]), Some("studio")), "{sm}");

    // cancelling a running job stops Studio's render too
    let req = Request::builder().method("POST").uri("/api/ai/imagegen/jobs").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"prompt": "slow", "width": 64, "height": 64, "model": "test-image-model"}).to_string())).unwrap();
    let id = serde_json::from_slice::<Value>(&to_bytes(app.clone().oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap()["job_id"].as_i64().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let req = Request::builder().method("POST").uri(format!("/api/ai/imagegen/jobs/{id}/cancel")).header(header::COOKIE, &gm).body(Body::empty()).unwrap();
    let c = app.clone().oneshot(req).await.unwrap();
    assert_eq!(c.status(), StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(seen.lock().unwrap().iter().any(|v| v.get("cancelled").is_some()), "Studio was told to stop");

    // Studio's detailer and prompt upsampler
    let j = run(json!({"prompt": "a knight", "width": 64, "height": 64, "model": "test-image-model", "detailer_targets": "face, hand:2", "detailer_denoise": 0.4, "enhance_prompt": "off"})).await;
    assert_eq!(j["status"], "done", "{j}");
    let r = last();
    assert_eq!((r["detailer"]["targets"].as_str(), r["detailer"]["denoise"].as_f64(), r["enhance_prompt"].as_bool()), (Some("face, hand:2"), Some(0.4), Some(false)), "{r}");
    let j = run(json!({"prompt": "a knight", "width": 64, "height": 64, "model": "test-image-model"})).await;
    assert!(last().get("detailer").is_none() && last().get("enhance_prompt").is_none(), "off unless asked: {j}");

    // LoRAs: Studio's own list (ids and names, for the loaded family), and the chosen ones go back as {id, weight}
    let l = get("/api/ai/imagegen/loras").await;
    assert_eq!((l["loras"].clone(), l["items"][0]["display_name"].as_str(), l["supports_lora"].as_bool(), l["family"].as_str()), (json!(["krea/Krea-2-LoRA-retroanime", "my-character"]), Some("Retro anime"), Some(true), Some("krea-2")), "{l}");
    assert!(seen.lock().unwrap().iter().any(|v| v["lora_query"].as_str() == Some("family=krea-2")), "the list is for the loaded family");
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "loras": "krea/Krea-2-LoRA-retroanime, my-character", "lora_weights": "0.8, 3.5"})).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(last()["loras"], json!([{"id": "krea/Krea-2-LoRA-retroanime", "weight": 0.8}, {"id": "my-character", "weight": 2.0}]), "ids kept exactly, weights 0..2: {}", last());
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model"})).await;
    assert!(last().get("loras").is_none(), "none unless chosen: {j}");
    lora_ok.store(false, std::sync::atomic::Ordering::SeqCst);
    let j = run(json!({"prompt": "p", "width": 64, "height": 64, "model": "test-image-model", "loras": "my-character", "lora_weights": "1"})).await;
    assert!(j["error"].as_str().unwrap_or("").contains("this quantised build has no adapters"), "a model without adapters says so instead of ignoring the choice: {j}");
}
