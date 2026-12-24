use std::path::PathBuf;

/// Everything comes from the environment, so the same image runs with or without the gateway (`ND_GATEWAY=0`, docker/entrypoint.sh).
#[derive(Clone, Debug)]
pub struct Config {
    /// Where the gateway listens (the port people connect to).
    pub listen: String,
    /// `static/` of the app.
    pub static_dir: PathBuf,
    /// Files Python may hand over by path (`X-Nd-Accel-Path`) must be below this folder (the data folder, which holds `uploads/`).
    pub accel_root: PathBuf,
    /// Secret shared with Python: sent as `X-Nd-Accel` so Python knows it is talking to the gateway.
    pub accel_token: String,
    /// Pass a client's `X-Forwarded-Proto` / `-Host` on (set when another reverse proxy is in front that sets them).
    pub trust_proxy: bool,
    /// `assets/templates` of the app, for the pages the gateway renders itself.
    pub templates_dir: PathBuf,
    /// Pages the gateway renders itself (`ND_RUST_ROUTES`, comma separated; empty = none: Python answers all of them). Rollback is this list.
    pub rust_routes: Vec<String>,
    /// The app's SQLite file (`DB_PATH`), for the writes the gateway makes itself.
    pub db_path: PathBuf,
    /// The session signing key (`SECRET_KEY`), for the cookie reader (not used to gate anything in phase 1).
    pub secret_key: Option<String>,
}

impl Config {
    /// The ready-made looks (TH-13): `assets/themes`, beside the templates; `ND_THEMES_DIR` overrides it.
    pub fn themes_dir(&self) -> PathBuf {
        std::env::var_os("ND_THEMES_DIR").map(PathBuf::from).unwrap_or_else(|| self.templates_dir.parent().unwrap_or(&self.templates_dir).join("themes"))
    }
}

impl Config {
    pub fn from_env() -> Config {
        let get = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string());
        Config {
            listen: get("ND_GATEWAY_LISTEN", "0.0.0.0:8000"),
            static_dir: PathBuf::from(get("ND_STATIC_DIR", "/app/static")),
            accel_root: PathBuf::from(get("ND_ACCEL_ROOT", "/data")),
            accel_token: get("ND_ACCEL_TOKEN", ""),
            trust_proxy: matches!(get("ND_GATEWAY_TRUST_PROXY", "0").as_str(), "1" | "true" | "yes"),
            templates_dir: PathBuf::from(get("ND_TEMPLATES_DIR", "/app/assets/templates")),
            rust_routes: get("ND_RUST_ROUTES", "login").split(',').map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect(),
            db_path: PathBuf::from(get("DB_PATH", "/data/world.db")),
            secret_key: std::env::var("SECRET_KEY").ok().filter(|v| !v.is_empty()).or_else(python_free_key),
        }
    }
}

/// With no Python app to sign sessions, a missing SECRET_KEY gets the same fallback app/main.py has: a random key for this process only
/// (every session ends at the next restart), with the same warning. Next to Python the gateway keeps reading what Python signs, so none is made.
/// `ND_PYTHON_FREE=1`: this gateway is the whole app (no Python behind it)
pub fn python_free() -> bool {
    matches!(std::env::var("ND_PYTHON_FREE").unwrap_or_default().trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn python_free_key() -> Option<String> {
    if !python_free() {
        return None;
    }
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    eprintln!("nd-gateway: SECRET_KEY is not set - falling back to a random per-process key. Every logged-in session will be invalidated on the next restart. Set SECRET_KEY in the environment.");
    Some(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// Mistakes in the setup that are otherwise silent, one plain sentence each (printed once at start; nothing is changed). `get` reads one setting.
pub fn startup_warnings(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out = vec![];
    if get("SECRET_KEY").map_or(true, |k| k.chars().count() < 32) {
        out.push("SECRET_KEY is not set or shorter than 32 characters: sessions are signed with a weak or per-process key.".to_string());
    }
    if !get("ND_PYTHON_FREE").is_some_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on")) {
        out.push("ND_PYTHON_FREE is not 1: the gateway will look for a Python app that this image does not have.".to_string());
    }
    let routes = get("ND_RUST_ROUTES").unwrap_or_default();
    let have: Vec<&str> = routes.split(',').map(str::trim).collect();
    let missing: Vec<&str> = ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].into_iter().filter(|r| !have.contains(r)).collect();
    if !missing.is_empty() {
        out.push(format!("ND_RUST_ROUTES is missing {}: those parts answer \"Not available here\".", missing.join(", ")));
    }
    if get("ND_BACKUP_DIR").is_none() {
        out.push("ND_BACKUP_DIR is not set: scheduled database snapshots are off.".to_string());
    }
    if get("COOKIE_SECURE").map_or(true, |v| v.trim().to_lowercase() != "true") {
        out.push("COOKIE_SECURE is not true: fine on plain http; set it to true when the site is served over https.".to_string());
    }
    out
}

#[cfg(test)]
mod startup_warning_tests {
    use super::startup_warnings;
    use std::collections::HashMap;

    fn warnings(pairs: &[(&str, &str)]) -> Vec<String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        startup_warnings(&|k| map.get(k).cloned())
    }

    #[test]
    fn good_settings_give_no_warning_and_none_give_five() {
        let good = [
            ("SECRET_KEY", "0123456789abcdef0123456789abcdef"), ("ND_PYTHON_FREE", "1"),
            ("ND_RUST_ROUTES", "login,dice_roll,live,pages,writes,ai,mcp,fans,auth"), ("ND_BACKUP_DIR", "/data/backups"), ("COOKIE_SECURE", "true"),
        ];
        assert!(warnings(&good).is_empty());
        assert_eq!(warnings(&[]).len(), 5);
    }

    #[test]
    fn missing_routes_are_named() {
        let w = warnings(&[("ND_RUST_ROUTES", "login,pages")]);
        assert!(w.iter().any(|l| l.contains("ND_RUST_ROUTES") && l.contains("ai")), "{w:?}");
    }
}
