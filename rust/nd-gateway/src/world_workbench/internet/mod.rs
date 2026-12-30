//! The Workbench's **Web** feature (docs/WORKBENCH_WEB.md): searching and reading the web, within a list of sites the GM keeps. Off until the GM turns it
//! on; every route is GM-only (the Workbench's gate) and every request goes through [`fetch::request`].

use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use super::{detail, now_secs, reply};

mod extract;
pub(crate) mod fetch;
pub(super) mod gather;
mod search;

#[cfg(debug_assertions)]
pub use fetch::test_dns;

/// A site that is on the list until the GM says otherwise
struct Default_ {
    domain: &'static str,
    name: &'static str,
    group: &'static str,
    search: &'static str,
    /// hosts that belong to the site besides the domain and www.
    hosts: &'static [&'static str],
}

macro_rules! langs {
    ($d:literal) => {
        &[concat!("en.", $d), concat!("ru.", $d), concat!("de.", $d), concat!("es.", $d), concat!("fr.", $d), concat!("ja.", $d), concat!("zh.", $d)]
    };
}

const DEFAULTS: [Default_; 13] = [
    Default_ { domain: "wikipedia.org", name: "Wikipedia", group: "info", search: "mediawiki", hosts: langs!("wikipedia.org") },
    Default_ { domain: "wiktionary.org", name: "Wiktionary", group: "info", search: "mediawiki", hosts: langs!("wiktionary.org") },
    Default_ { domain: "wikisource.org", name: "Wikisource", group: "info", search: "mediawiki", hosts: langs!("wikisource.org") },
    Default_ { domain: "wikivoyage.org", name: "Wikivoyage", group: "info", search: "mediawiki", hosts: langs!("wikivoyage.org") },
    Default_ { domain: "britannica.com", name: "Britannica", group: "info", search: "none", hosts: &[] },
    Default_ { domain: "worldhistory.org", name: "World History Encyclopedia", group: "info", search: "none", hosts: &[] },
    Default_ { domain: "plato.stanford.edu", name: "Stanford Encyclopedia of Philosophy", group: "info", search: "none", hosts: &[] },
    Default_ { domain: "gutenberg.org", name: "Project Gutenberg", group: "info", search: "none", hosts: &[] },
    Default_ { domain: "huggingface.co", name: "Hugging Face", group: "ai", search: "huggingface", hosts: &[] },
    Default_ { domain: "unsloth.ai", name: "Unsloth", group: "ai", search: "none", hosts: &[] },
    Default_ { domain: "dev.to", name: "DEV Community", group: "ai", search: "devto", hosts: &[] },
    Default_ { domain: "github.com", name: "GitHub", group: "ai", search: "github", hosts: &["api.github.com", "raw.githubusercontent.com"] },
    Default_ { domain: "crewmark.ai", name: "Crewmark", group: "ai", search: "none", hosts: &[] },
];

pub(super) const SEARCH_KINDS: [&str; 6] = ["auto", "mediawiki", "huggingface", "devto", "github", "none"];

/// (key, name, needs a key, the fixed host)
pub(super) const ENGINES: [(&str, &str, &str, &str); 8] = [
    ("searxng", "SearXNG", "url", ""),
    ("marginalia", "Marginalia", "optional", "api2.marginalia-search.com"),
    ("brave", "Brave Search", "key", "api.search.brave.com"),
    ("mojeek", "Mojeek", "key", "api.mojeek.com"),
    ("tavily", "Tavily", "key", "api.tavily.com"),
    ("serper", "Serper (Google results)", "key", "google.serper.dev"),
    ("exa", "Exa", "key", "api.exa.ai"),
    // "key+folder": also the id of the Yandex Cloud folder the key belongs to
    ("yandex", "Yandex", "key+folder", "searchapi.api.cloud.yandex.net"),
];

#[derive(Clone, Debug)]
pub(crate) struct Site {
    pub id: i64,
    pub domain: String,
    pub name: String,
    pub group: String,
    pub subdomains: bool,
    pub enabled: bool,
    pub search: String,
    pub hosts: Vec<String>,
}

impl Site {
    pub(crate) fn allows(&self, host: &str) -> bool {
        host == self.domain
            || host.strip_prefix("www.") == Some(self.domain.as_str())
            || self.hosts.iter().any(|h| h == host)
            || (self.subdomains && host.len() > self.domain.len() + 1 && host.ends_with(&self.domain) && host.as_bytes()[host.len() - self.domain.len() - 1] == b'.')
    }

    /// Which search API of its own this site has ("" = none)
    pub(crate) fn own_search(&self) -> &str {
        match self.search.as_str() {
            "none" => "",
            "auto" => {
                let wiki = [".fandom.com", ".wiki.gg", ".wikipedia.org", ".miraheze.org"].iter().any(|s| self.domain.ends_with(s));
                if wiki { "mediawiki" } else { "" }
            }
            other => other,
        }
    }
}

/// What may be reached, read once per turn
#[derive(Clone, Debug, Default)]
pub(crate) struct Policy {
    pub enabled: bool,
    pub show_other: bool,
    pub sites: Vec<Site>,
    pub searxng: Option<String>,
    /// the engines switched on, with their keys (the key stays on the server)
    pub engines: Vec<(&'static str, String)>,
    pub yandex_folder: String,
}

impl Policy {
    pub(crate) fn allows_host(&self, host: &str) -> bool {
        self.sites.iter().any(|s| s.enabled && s.allows(host))
    }
    pub(crate) fn engine(&self, key: &str) -> Option<&str> {
        self.engines.iter().find(|e| e.0 == key).map(|e| e.1.as_str())
    }
}

/// The tables, and every default site that was never offered before: one that the GM removed stays removed.
pub(crate) fn ensure_tables(db: &Connection) -> bool {
    let made = db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_web_sites (id INTEGER PRIMARY KEY AUTOINCREMENT, domain TEXT NOT NULL UNIQUE, subdomains INTEGER NOT NULL DEFAULT 0,
            enabled INTEGER NOT NULL DEFAULT 1, search TEXT NOT NULL DEFAULT 'auto', created_at INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS ai_web_seeded (domain TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS ai_web_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '');",
    );
    if made.is_err() {
        return false;
    }
    let seeded: i64 = db.query_row("SELECT COUNT(*) FROM ai_web_seeded", [], |r| r.get(0)).unwrap_or(0);
    if seeded >= DEFAULTS.len() as i64 {
        return true;
    }
    for d in &DEFAULTS {
        if db.execute("INSERT OR IGNORE INTO ai_web_seeded (domain) VALUES (?1)", [d.domain]).unwrap_or(0) == 1 {
            add_default(db, d);
        }
    }
    true
}

fn add_default(db: &Connection, d: &Default_) -> usize {
    db.execute("INSERT OR IGNORE INTO ai_web_sites (domain, subdomains, enabled, search, created_at) VALUES (?1, 0, 1, ?2, ?3)", params![d.domain, d.search, now_secs()]).unwrap_or(0)
}

fn setting(db: &Connection, key: &str) -> String {
    db.query_row("SELECT value FROM ai_web_settings WHERE key=?1", [key], |r| r.get(0)).unwrap_or_default()
}

fn set(db: &Connection, key: &str, value: &str) {
    let _ = db.execute("INSERT INTO ai_web_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value]);
}

fn sites(db: &Connection) -> Vec<Site> {
    let Ok(mut st) = db.prepare("SELECT id, domain, subdomains, enabled, search FROM ai_web_sites ORDER BY id") else { return vec![] };
    st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, i64>(3)? != 0, r.get::<_, String>(4)?)))
        .map(|it| {
            it.flatten()
                .map(|(id, domain, subdomains, enabled, search)| {
                    let d = DEFAULTS.iter().find(|d| d.domain == domain);
                    Site {
                        id,
                        name: d.map_or_else(|| domain.clone(), |d| d.name.to_string()),
                        group: d.map_or("own", |d| d.group).to_string(),
                        hosts: d.map(|d| d.hosts.iter().map(|h| h.to_string()).collect()).unwrap_or_default(),
                        domain,
                        subdomains,
                        enabled,
                        search,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn policy(db: &Connection) -> Policy {
    ensure_tables(db);
    let searxng = Some(setting(db, "searxng_url")).filter(|u| !u.is_empty());
    let engines = ENGINES
        .iter()
        .filter_map(|(key, _, needs, _)| {
            if setting(db, &format!("engine_{key}")) != "1" {
                return None;
            }
            let secret = setting(db, &format!("key_{key}"));
            match *needs {
                "url" => searxng.is_some().then(|| (*key, String::new())),
                "optional" => Some((*key, if secret.is_empty() { "public".to_string() } else { secret })),
                "key+folder" => (!secret.is_empty() && !setting(db, "yandex_folder").is_empty()).then_some((*key, secret)),
                _ => (!secret.is_empty()).then_some((*key, secret)),
            }
        })
        .collect();
    Policy { enabled: setting(db, "enabled") == "1", show_other: setting(db, "show_other") == "1", sites: sites(db), searxng, engines, yandex_folder: setting(db, "yandex_folder") }
}

/// Is the feature on? (cheap: for offering the toggle and the agent's tools)
pub(crate) fn is_on(db: &Connection) -> bool {
    ensure_tables(db) && setting(db, "enabled") == "1"
}

/// A domain as typed or pasted (`https://Example.com/x` is `example.com`); refused: addresses, single words, local names
pub(super) fn domain_of(text: &str) -> Result<String, &'static str> {
    const HOW: &str = "Write a site's domain, like example.com";
    let mut t = text.trim().to_ascii_lowercase();
    if let Some((_, rest)) = t.split_once("://") {
        t = rest.to_string();
    }
    let t = t.split(['/', '?', '#']).next().unwrap_or("").trim_end_matches('.');
    if !t.is_ascii() {
        return Err("Write a domain with other letters in its punycode form (xn--…)");
    }
    let t = t.strip_prefix("*.").unwrap_or(t);
    let t = t.strip_prefix("www.").unwrap_or(t);
    let labels: Vec<&str> = t.split('.').collect();
    let good = |l: &&str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if t.len() > 253 || labels.len() < 2 || !labels.iter().all(good) || labels.last().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return Err(HOW);
    }
    if matches!(labels.last(), Some(&"local" | &"localhost" | &"internal" | &"lan")) || t.ends_with(".home.arpa") {
        return Err("Only public sites can be listed; the SearXNG address is set on its own");
    }
    if ["co.uk", "org.uk", "ac.uk", "com.au", "co.nz", "co.jp", "com.br", "com.cn", "co.in"].contains(&t) {
        return Err(HOW);
    }
    Ok(t.to_string())
}

/// The SearXNG address: http(s), a host, an optional port and path; no user name, no query
fn searxng_url(text: &str) -> Result<String, &'static str> {
    const HOW: &str = "Write the address of your SearXNG, like http://192.168.1.10:8080";
    let t = text.trim().trim_end_matches('/');
    if t.is_empty() {
        return Ok(String::new());
    }
    let uri: hyper::Uri = t.parse().map_err(|_| HOW)?;
    if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none_or(str::is_empty) || uri.authority().is_some_and(|a| a.as_str().contains('@')) || uri.query().is_some() || t.contains(['#', '\\', ' ']) || t.len() > 300 {
        return Err(HOW);
    }
    Ok(t.to_string())
}

/// What the page is told: never a key
pub(super) fn view(db: &Connection) -> Value {
    let p = policy(db);
    let engines: Vec<Value> = ENGINES
        .iter()
        .map(|(key, name, needs, host)| json!({"key": key, "name": name, "needs": needs, "host": host, "on": setting(db, &format!("engine_{key}")) == "1", "has_key": !setting(db, &format!("key_{key}")).is_empty(), "ready": p.engine(key).is_some(), "folder": if *needs == "key+folder" { setting(db, "yandex_folder") } else { String::new() }}))
        .collect();
    let ready: Vec<&str> = ENGINES.iter().filter(|e| p.engine(e.0).is_some()).map(|e| e.1).collect();
    let sites: Vec<Value> = p
        .sites
        .iter()
        .map(|s| {
            let own = match s.own_search() {
                "mediawiki" => "MediaWiki API",
                "huggingface" => "Hugging Face API",
                "devto" => "DEV API",
                "github" => "GitHub API (repositories)",
                _ => "",
            };
            let mut by: Vec<&str> = if own.is_empty() { vec![] } else { vec![own] };
            by.extend(ready.iter().copied());
            json!({"id": s.id, "domain": s.domain, "name": s.name, "group": s.group, "subdomains": s.subdomains, "enabled": s.enabled, "search": s.search, "hosts": s.hosts, "searched_by": by, "own": own})
        })
        .collect();
    let missing = DEFAULTS.iter().filter(|d| !p.sites.iter().any(|s| s.domain == d.domain)).count();
    json!({"ok": true, "enabled": p.enabled, "show_other": p.show_other, "searxng_url": setting(db, "searxng_url"), "engines": engines, "sites": sites, "missing_defaults": missing, "search_kinds": SEARCH_KINDS})
}

/// `POST /api/ai/web`: the switch, the engines and their keys
pub(super) fn save_settings(db: &Connection, input: &Map<String, Value>) -> Response<Body> {
    ensure_tables(db);
    if let Some(u) = input.get("searxng_url").and_then(Value::as_str) {
        match searxng_url(u) {
            Ok(u) => set(db, "searxng_url", &u),
            Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, e),
        }
    }
    for key in ["enabled", "show_other"] {
        if let Some(b) = input.get(key).and_then(Value::as_bool) {
            set(db, key, if b { "1" } else { "0" });
        }
    }
    if let Some(list) = input.get("engines").and_then(Value::as_object) {
        for (key, v) in list {
            if !ENGINES.iter().any(|e| e.0 == key) {
                return detail(StatusCode::UNPROCESSABLE_ENTITY, "No such search engine");
            }
            if let Some(on) = v.get("on").and_then(Value::as_bool) {
                set(db, &format!("engine_{key}"), if on { "1" } else { "0" });
            }
            if let Some(f) = v.get("folder").and_then(Value::as_str).filter(|_| key == "yandex") {
                let f = f.trim();
                if f.len() > 60 || !f.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return detail(StatusCode::UNPROCESSABLE_ENTITY, "That does not look like a folder id");
                }
                set(db, "yandex_folder", f);
            }
            // a key is only ever replaced or removed; it is never read back
            if let Some(k) = v.get("key").and_then(Value::as_str) {
                let k = k.trim();
                if k.len() > 300 || !k.chars().all(|c| c.is_ascii_graphic()) {
                    return detail(StatusCode::UNPROCESSABLE_ENTITY, "That does not look like an API key");
                }
                set(db, &format!("key_{key}"), k);
            }
        }
    }
    reply(StatusCode::OK, &view(db))
}

pub(super) fn add_site(db: &Connection, input: &Map<String, Value>) -> Response<Body> {
    ensure_tables(db);
    let domain = match domain_of(input.get("domain").and_then(Value::as_str).unwrap_or("")) {
        Ok(d) => d,
        Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, e),
    };
    let subdomains = input.get("subdomains").and_then(Value::as_bool).unwrap_or(false);
    let search = input.get("search").and_then(Value::as_str).filter(|s| SEARCH_KINDS.contains(s)).unwrap_or("auto");
    let count: i64 = db.query_row("SELECT COUNT(*) FROM ai_web_sites", [], |r| r.get(0)).unwrap_or(0);
    if count >= 100 {
        return detail(StatusCode::CONFLICT, "The list is full (100 sites): remove one first");
    }
    match db.execute("INSERT OR IGNORE INTO ai_web_sites (domain, subdomains, enabled, search, created_at) VALUES (?1,?2,1,?3,?4)", params![domain, subdomains, search, now_secs()]) {
        Ok(1) => reply(StatusCode::OK, &view(db)),
        _ => detail(StatusCode::CONFLICT, "That site is already on the list"),
    }
}

pub(super) fn update_site(db: &Connection, id: i64, input: &Map<String, Value>) -> Response<Body> {
    ensure_tables(db);
    if db.query_row("SELECT 1 FROM ai_web_sites WHERE id=?1", [id], |_| Ok(())).is_err() {
        return detail(StatusCode::NOT_FOUND, "No such site");
    }
    for key in ["enabled", "subdomains"] {
        if let Some(b) = input.get(key).and_then(Value::as_bool) {
            let _ = db.execute(&format!("UPDATE ai_web_sites SET {key}=?1 WHERE id=?2"), params![b, id]);
        }
    }
    if let Some(s) = input.get("search").and_then(Value::as_str) {
        if !SEARCH_KINDS.contains(&s) {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, "No such way to search");
        }
        let _ = db.execute("UPDATE ai_web_sites SET search=?1 WHERE id=?2", params![s, id]);
    }
    reply(StatusCode::OK, &view(db))
}

pub(super) fn delete_site(db: &Connection, id: i64) -> Response<Body> {
    ensure_tables(db);
    if db.execute("DELETE FROM ai_web_sites WHERE id=?1", [id]).unwrap_or(0) == 0 {
        return detail(StatusCode::NOT_FOUND, "No such site");
    }
    reply(StatusCode::OK, &view(db))
}

/// The default sites that are not on the list are added again; the ones there keep what the GM set
pub(super) fn restore_defaults(db: &Connection) -> Response<Body> {
    ensure_tables(db);
    for d in &DEFAULTS {
        add_default(db, d);
    }
    reply(StatusCode::OK, &view(db))
}

/// `POST /api/ai/web/try {query}` or `{url}`: what a search or a read gives, for setting things up. Called from a blocking thread.
pub(super) fn try_it(db: &Connection, input: &Map<String, Value>) -> Response<Body> {
    let p = policy(db);
    if !p.enabled {
        return detail(StatusCode::CONFLICT, "Turn the Web feature on first");
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "No network access from here") };
    let url = input.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if !url.is_empty() {
        return match rt.block_on(gather::read_page(&p, &url)) {
            Ok(page) => reply(StatusCode::OK, &json!({"ok": true, "url": page.url, "title": page.title, "text": super::clean(&page.text, 1000), "cut": page.cut})),
            Err(e) => reply(StatusCode::OK, &json!({"ok": false, "detail": e})),
        };
    }
    let query = super::clean(input.get("query").and_then(Value::as_str).unwrap_or(""), 200);
    if query.is_empty() {
        return detail(StatusCode::BAD_REQUEST, "Write something to search for");
    }
    let found = rt.block_on(search::run(&p, &[query], "en"));
    let list = |h: &[search::Hit]| h.iter().take(10).map(|h| json!({"url": h.url, "title": h.title, "by": h.by})).collect::<Vec<_>>();
    reply(StatusCode::OK, &json!({"ok": true, "results": list(&found.hits), "other": list(&found.other), "problems": found.problems}))
}
