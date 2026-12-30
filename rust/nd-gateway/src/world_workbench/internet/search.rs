//! Searching: the allowed sites' own search APIs, and the search engines the GM switched on. Whatever an engine finds, only results on allowed sites can be
//! read; the rest are listed (title and link) when the GM asked for that.
//!
//! Formats (checked 2026-12-29, see docs/WORKBENCH_WEB.md for what could and could not be verified): MediaWiki `list=search` (formatversion 2), Hugging Face
//! `/api/models` and `/api/docs/search`, DEV `/api/articles/search`, GitHub `/search/repositories`, SearXNG `/search?format=json`, Marginalia `/search`,
//! Brave `/res/v1/web/search`, Mojeek `/search?fmt=json`, Tavily `POST /search`. Added 2026-12-30 from client libraries, not the vendors' documentation: Serper `POST /search`
//! (crewai-tools), Exa `POST /search` (exa-py), Yandex `POST /v2/web/search` with XML in `rawData` (yandex-ai-studio-sdk; its host name is not confirmed).

use futures_util::StreamExt;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

use super::fetch::{self, Purpose, MAX_API_BYTES};
use super::{extract, Policy, Site, ENGINES};

/// At most this many requests for one search
const MOST_REQUESTS: usize = 18;
const AT_ONCE: usize = 6;
/// Sites without a search of their own that are asked about through an engine (`site:domain`)
const TARGETED: usize = 4;
const PER_SOURCE: usize = 5;

#[derive(Clone, Debug)]
pub(crate) struct Hit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    /// which search found it
    pub by: String,
}

#[derive(Default, Debug)]
pub(crate) struct Found {
    /// on allowed sites, best first
    pub hits: Vec<Hit>,
    /// elsewhere: listed, never read (only filled when the GM switched that on)
    pub other: Vec<Hit>,
    pub problems: Vec<String>,
    /// (query, where it went)
    pub sent: Vec<(String, Vec<String>)>,
}

#[derive(Clone)]
enum Job {
    Site(Site, String),
    Engine(&'static str, String),
}

const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const PATH_KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~').remove(b'/').remove(b':').remove(b'(').remove(b')').remove(b',').remove(b'\'');

fn q(s: &str) -> String {
    utf8_percent_encode(s, KEEP).to_string()
}

/// The language a wiki is searched in: the script of the query, else the GM's
pub(crate) fn language_of<'a>(query: &str, ui: &'a str) -> &'a str {
    let has = |a: u32, b: u32| query.chars().any(|c| (a..=b).contains(&(c as u32)));
    if has(0x0400, 0x04FF) {
        "ru"
    } else if has(0x3040, 0x30FF) {
        "ja"
    } else if has(0x4E00, 0x9FFF) {
        if ui == "ja" { "ja" } else { "zh" }
    } else {
        ui
    }
}

fn jobs(policy: &Policy, queries: &[String]) -> Vec<Job> {
    let sites: Vec<&Site> = policy.sites.iter().filter(|s| s.enabled).collect();
    // sites that only an engine can search, asked about one by one where the engine knows `site:`
    let targeted = ["searxng", "serper", "brave", "yandex"].into_iter().find(|e| policy.engine(e).is_some());
    let mut out = Vec::new();
    for (i, query) in queries.iter().enumerate() {
        for (engine, ..) in ENGINES.iter() {
            if policy.engine(engine).is_some() {
                out.push(Job::Engine(engine, query.clone()));
            }
        }
        for s in sites.iter().filter(|s| !s.own_search().is_empty()) {
            out.push(Job::Site((*s).clone(), query.clone()));
        }
        if i == 0 {
            if let Some(engine) = targeted {
                for s in sites.iter().filter(|s| s.own_search().is_empty()).take(TARGETED) {
                    out.push(Job::Engine(engine, format!("{query} site:{}", s.domain)));
                }
            }
        }
    }
    out.truncate(MOST_REQUESTS);
    out
}

async fn get_json(policy: &Policy, purpose: Purpose, url: &str, headers: Vec<(&'static str, String)>, body: Option<&Value>) -> Result<Value, (u16, String)> {
    let r = fetch::request(policy, purpose, url, fetch::Send { headers, json: body }, MAX_API_BYTES).await.map_err(|e| (0, e))?;
    if r.status != 200 {
        let why = match r.status {
            401 | 403 => "refused the request (check the key)",
            429 => "is asked too often (rate limit)",
            503 => "is busy or rate limited",
            _ => "answered with an error",
        };
        return Err((r.status, format!("{why}, HTTP {}", r.status)));
    }
    serde_json::from_slice(&r.body).map_err(|_| (r.status, "answered with something that is not JSON".to_string()))
}

fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    extract::tidy(&extract::unescape(&out)).replace('\n', " ").chars().take(300).collect()
}

fn hits(list: Option<&Value>, by: &str, url: &str, title: &str, snippet: &str) -> Vec<Hit> {
    list.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(10)
                .filter_map(|r| {
                    let u = r[url].as_str()?.to_string();
                    let t = plain(r[title].as_str().unwrap_or(""));
                    Some(Hit { title: if t.is_empty() { u.clone() } else { t }, url: u, snippet: plain(r[snippet].as_str().unwrap_or("")), by: by.to_string() })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The host of a wiki with several languages that is asked
fn wiki_host(site: &Site, lang: &str) -> String {
    let of = |l: &str| format!("{l}.{}", site.domain);
    [of(lang), of("en")].into_iter().find(|h| site.hosts.contains(h)).unwrap_or_else(|| {
        // a list of every language: subdomains included means the language host may be asked
        if site.subdomains && site.domain == "wikipedia.org" { of(lang) } else { site.domain.clone() }
    })
}

async fn mediawiki(policy: &Policy, site: &Site, query: &str, lang: &str) -> Result<Vec<Hit>, String> {
    let host = wiki_host(site, lang);
    let wikimedia = ["wikipedia.org", "wiktionary.org", "wikisource.org", "wikivoyage.org", "wikimedia.org", "wikibooks.org", "wikiquote.org"].iter().any(|d| site.domain.ends_with(d));
    let paths: &[&str] = if wikimedia { &["/w/api.php"] } else { &["/api.php", "/w/api.php"] };
    let scheme = fetch::scheme_for(&host);
    let mut last = String::new();
    for path in paths {
        let url = format!("{scheme}://{host}{path}?action=query&list=search&srsearch={}&srlimit={PER_SOURCE}&srprop=snippet&format=json&formatversion=2&utf8=1", q(query));
        match get_json(policy, Purpose::SiteApi, &url, vec![("accept", "application/json".into())], None).await {
            Ok(v) => {
                let farm = [".fandom.com", ".wiki.gg"].iter().any(|d| host.ends_with(d));
                let prefix = if *path == "/w/api.php" || farm { "/wiki/" } else { "/index.php?title=" };
                return Ok(v["query"]["search"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|r| {
                                let title = r["title"].as_str()?;
                                let slug = utf8_percent_encode(&title.replace(' ', "_"), PATH_KEEP).to_string();
                                Some(Hit { url: format!("{scheme}://{host}{prefix}{slug}"), title: plain(title), snippet: plain(r["snippet"].as_str().unwrap_or("")), by: site.name.clone() })
                            })
                            .collect()
                    })
                    .unwrap_or_default());
            }
            Err((status, e)) => {
                last = format!("{host} {}", e.trim_start_matches(&host));
                if status != 404 {
                    break;
                }
            }
        }
    }
    Err(last)
}

async fn site_search(policy: &Policy, site: &Site, query: &str, lang: &str) -> Result<Vec<Hit>, String> {
    let scheme = fetch::scheme_for(&site.domain);
    let d = &site.domain;
    let fail = |(_, e): (u16, String)| format!("{} {e}", site.name);
    let accept = |a: &str| vec![("accept", a.to_string())];
    match site.own_search() {
        "mediawiki" => mediawiki(policy, site, query, lang).await,
        "huggingface" => {
            let mut out = Vec::new();
            let docs = get_json(policy, Purpose::SiteApi, &format!("{scheme}://{d}/api/docs/search?q={}&limit={PER_SOURCE}", q(query)), accept("application/json"), None).await.map_err(fail);
            match docs {
                Ok(v) => out.extend(hits(Some(&v), "Hugging Face docs", "source_page_url", "source_page_title", "text")),
                Err(e) => return Err(e),
            }
            let models = get_json(policy, Purpose::SiteApi, &format!("{scheme}://{d}/api/models?search={}&limit={PER_SOURCE}", q(query)), accept("application/json"), None).await.map_err(fail)?;
            for m in models.as_array().into_iter().flatten().take(PER_SOURCE) {
                if let Some(id) = m["id"].as_str() {
                    out.push(Hit { url: format!("{scheme}://{d}/{}", utf8_percent_encode(id, PATH_KEEP)), title: plain(id), snippet: format!("Model; task {}; {} downloads", m["pipeline_tag"].as_str().unwrap_or("unknown"), m["downloads"].as_i64().unwrap_or(0)), by: "Hugging Face models".into() });
                }
            }
            Ok(out)
        }
        "devto" => {
            let v = get_json(policy, Purpose::SiteApi, &format!("{scheme}://{d}/api/articles/search?q={}&per_page={PER_SOURCE}", q(query)), accept("application/vnd.forem.api-v1+json"), None).await.map_err(fail)?;
            Ok(hits(Some(&v), &site.name, "url", "title", "description"))
        }
        "github" => {
            let v = get_json(policy, Purpose::SiteApi, &format!("{scheme}://api.{d}/search/repositories?q={}&per_page={PER_SOURCE}", q(query)), accept("application/vnd.github+json"), None).await.map_err(fail)?;
            Ok(hits(v.get("items"), &site.name, "html_url", "full_name", "description"))
        }
        _ => Ok(vec![]),
    }
}

async fn engine_search(policy: &Policy, engine: &'static str, query: &str) -> Result<Vec<Hit>, String> {
    let Some(key) = policy.engine(engine).map(str::to_string) else { return Ok(vec![]) };
    let (_, name, _, host) = *ENGINES.iter().find(|e| e.0 == engine).expect("a listed engine");
    let fail = |(status, e): (u16, String)| {
        if engine == "searxng" && status == 403 {
            "SearXNG does not give JSON: add json to search.formats in its settings.yml".to_string()
        } else {
            format!("{name} {e}")
        }
    };
    let base = || {
        let test = format!("{}.engine.test", host.split('.').rev().nth(1).unwrap_or(""));
        if fetch::scheme_for(&test) == "http" { format!("http://{test}") } else { format!("https://{host}") }
    };
    let json_accept = || ("accept", "application/json".to_string());
    match engine {
        "searxng" => {
            let b = policy.searxng.clone().unwrap_or_default();
            let v = get_json(policy, Purpose::Searxng, &format!("{b}/search?q={}&format=json", q(query)), vec![json_accept()], None).await.map_err(fail)?;
            Ok(hits(v.get("results"), name, "url", "title", "content"))
        }
        "marginalia" => {
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/search?query={}&count=10", base(), q(query)), vec![json_accept(), ("api-key", key)], None).await.map_err(fail)?;
            Ok(hits(v.get("results"), name, "url", "title", "description"))
        }
        "brave" => {
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/res/v1/web/search?q={}&count=10", base(), q(query)), vec![json_accept(), ("x-subscription-token", key)], None).await.map_err(fail)?;
            Ok(hits(v.pointer("/web/results"), name, "url", "title", "description"))
        }
        "mojeek" => {
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/search?q={}&api_key={}&fmt=json&t=10", base(), q(query), q(&key)), vec![json_accept()], None).await.map_err(fail)?;
            Ok(hits(v.pointer("/response/results"), name, "url", "title", "desc"))
        }
        "tavily" => {
            let domains: Vec<&str> = policy.sites.iter().filter(|s| s.enabled).map(|s| s.domain.as_str()).collect();
            let mut body = json!({"query": query, "max_results": 10, "search_depth": "basic"});
            if !policy.show_other && !domains.is_empty() {
                body["include_domains"] = json!(domains);
            }
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/search", base()), vec![json_accept(), ("authorization", format!("Bearer {key}"))], Some(&body)).await.map_err(fail)?;
            Ok(hits(v.get("results"), name, "url", "title", "content"))
        }
        "serper" => {
            let body = json!({"q": query, "num": 10});
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/search", base()), vec![json_accept(), ("x-api-key", key)], Some(&body)).await.map_err(fail)?;
            Ok(hits(v.get("organic"), name, "link", "title", "snippet"))
        }
        "exa" => {
            let domains: Vec<&str> = policy.sites.iter().filter(|s| s.enabled).map(|s| s.domain.as_str()).collect();
            let mut body = json!({"query": query, "numResults": 10, "contents": {"text": {"maxCharacters": 300}}});
            if !policy.show_other && !domains.is_empty() {
                body["includeDomains"] = json!(domains);
            }
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/search", base()), vec![json_accept(), ("x-api-key", key)], Some(&body)).await.map_err(fail)?;
            Ok(hits(v.get("results"), name, "url", "title", "text"))
        }
        "yandex" => {
            let russian = language_of(query, "en") == "ru";
            let body = json!({"query": {"searchType": if russian { "SEARCH_TYPE_RU" } else { "SEARCH_TYPE_COM" }, "queryText": query}, "folderId": policy.yandex_folder,
                "groupSpec": {"groupMode": "GROUP_MODE_FLAT", "groupsOnPage": "10"}, "responseFormat": "FORMAT_XML"});
            let v = get_json(policy, Purpose::Engine(host), &format!("{}/v2/web/search", base()), vec![json_accept(), ("authorization", format!("Api-Key {key}"))], Some(&body)).await.map_err(fail)?;
            yandex_hits(v["rawData"].as_str().unwrap_or(""), name).map_err(|e| format!("{name} {e}"))
        }
        _ => Ok(vec![]),
    }
}

/// Yandex answers with XML, base64 encoded: `<doc><url/><title/><passages><passage/>` (words that matched are wrapped in tags of their own)
fn yandex_hits(raw: &str, by: &str) -> Result<Vec<Hit>, String> {
    use base64::Engine as _;
    const BAD: &str = "answered with something that could not be read";
    let bytes = base64::engine::general_purpose::STANDARD.decode(raw.trim()).map_err(|_| BAD)?;
    let text = String::from_utf8(bytes).map_err(|_| BAD)?;
    let doc = roxmltree::Document::parse(&text).map_err(|_| BAD)?;
    if let Some(e) = doc.descendants().find(|n| n.has_tag_name("error")) {
        // 15: nothing was found
        return if e.attribute("code") == Some("15") { Ok(vec![]) } else { Err(format!("answered with an error (code {})", e.attribute("code").unwrap_or("unknown"))) };
    }
    let all = |n: roxmltree::Node| n.descendants().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>();
    Ok(doc
        .descendants()
        .filter(|n| n.has_tag_name("doc"))
        .take(10)
        .filter_map(|d| {
            let of = |tag: &str| d.descendants().find(|n| n.has_tag_name(tag)).map(all).unwrap_or_default();
            let url = of("url").trim().to_string();
            let title = extract::tidy(&of("title")).replace('\n', " ");
            let snippet: String = extract::tidy(&of("passage")).replace('\n', " ").chars().take(300).collect();
            (!url.is_empty()).then(|| Hit { title: if title.is_empty() { url.clone() } else { title }, url, snippet, by: by.to_string() })
        })
        .collect())
}

/// Every query to every source, allowed results ranked by how many of the query's words they show (sources take turns among equals)
pub(crate) async fn run(policy: &Policy, queries: &[String], ui_lang: &str) -> Found {
    let jobs = jobs(policy, queries);
    let mut found = Found::default();
    if jobs.is_empty() {
        found.problems.push("No allowed site can be searched and no search engine is set up: only links you paste can be read".into());
        return found;
    }
    for job in &jobs {
        let (query, to) = match job {
            Job::Site(s, query) => (query.clone(), s.name.clone()),
            Job::Engine(e, query) => (query.clone(), ENGINES.iter().find(|x| x.0 == *e).map_or("", |x| x.1).to_string()),
        };
        match found.sent.iter_mut().find(|s| s.0 == query) {
            Some(s) if !s.1.contains(&to) => s.1.push(to),
            Some(_) => {}
            None => found.sent.push((query, vec![to])),
        }
    }
    let answers: Vec<Result<Vec<Hit>, String>> = futures_util::stream::iter(jobs.into_iter().map(|job| async move {
        match job {
            Job::Site(s, query) => site_search(policy, &s, &query, language_of(&query, ui_lang)).await,
            Job::Engine(e, query) => engine_search(policy, e, &query).await,
        }
    }))
    .buffered(AT_ONCE)
    .collect()
    .await;
    let mut by_source: Vec<Vec<Hit>> = Vec::new();
    for a in answers {
        match a {
            Ok(list) => by_source.push(list),
            Err(e) => {
                if !found.problems.contains(&e) {
                    found.problems.push(e);
                }
            }
        }
    }
    // one from each source in turn
    let mut seen = std::collections::HashSet::new();
    let longest = by_source.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for list in &by_source {
            let Some(h) = list.get(i) else { continue };
            if !seen.insert(h.url.trim_end_matches('/').to_string()) {
                continue;
            }
            if fetch::check(policy, Purpose::Page, &h.url).is_ok() {
                found.hits.push(h.clone());
            } else if policy.show_other && (h.url.starts_with("https://") || h.url.starts_with("http://")) && found.other.len() < 8 {
                found.other.push(h.clone());
            }
        }
    }
    let terms = super::super::query_terms(&queries.join(" ").replace("site:", " "));
    let score = |h: &Hit| {
        let (t, s) = (super::super::query_terms(&h.title), super::super::query_terms(&h.snippet));
        terms.iter().map(|w| 3 * usize::from(t.contains(w)) + usize::from(s.contains(w))).sum::<usize>()
    };
    found.hits.sort_by_key(|h| std::cmp::Reverse(score(h)));
    found.hits.truncate(20);
    found
}
