# Workbench: searching and reading the web

The GM can let the World Workbench search the web and read pages, on a list of sites they keep. Off until turned on. GM only.

## Using it

1. Workbench → **Answer settings** → **Web search** → tick *Let the Workshop search and read allowed web sites*.
2. Press **🌐 Web** next to the other modes. It stays on until turned off.
3. Ask. The answer cites pages as `[W1]`; under it, *From the web* lists the queries sent, where they went, the pages read, and anything that failed.
   A link to an allowed site pasted into the message is read too. Without the Web switch nothing is fetched, pasted links included.
4. The agent has its own tick box, *Let it search the web*.

The older "web" *source* (Sources tab: add one page by its address) is a separate GM action and is not governed by this list.

## The list of allowed sites

One list per instance. Each site can be switched off, removed, and widened to its subdomains. A removed default stays removed after restarts and updates;
**Restore default sites** adds the missing ones back.

| Site | Searched without setting anything up | Notes |
|---|---|---|
| wikipedia.org, wiktionary.org, wikisource.org, wikivoyage.org | yes, MediaWiki API | en, ru, de, es, fr, ja, zh hosts; the language follows the query's script, else the interface |
| britannica.com, worldhistory.org, plato.stanford.edu, gutenberg.org | no | engine or pasted link |
| huggingface.co | yes: `/api/docs/search`, `/api/models` | |
| dev.to | yes: `/api/articles/search` | |
| github.com | yes: repository search on api.github.com | also opens raw.githubusercontent.com; unauthenticated limit is low |
| unsloth.ai, crewmark.ai | no | engine or pasted link |

A site you add is searched through its MediaWiki API when its name says it is a wiki (`*.fandom.com`, `*.wiki.gg`, `*.miraheze.org`) or you tick *Search it as a wiki*; otherwise by an engine.

## Search engines (all optional)

Engines are asked for results only. Results outside the allowed list are never read; with *Also list results from other sites* they are shown as links
with an **Allow this site** button. API keys are stored in the server's database and never sent back to the page.

| Engine | Needs | Request |
|---|---|---|
| SearXNG (your own) | its address | `GET {address}/search?q=&format=json` |
| Marginalia | nothing (shared `public` key, often busy) or a key | `GET api2.marginalia-search.com/search?query=` |
| Brave Search | key | `GET api.search.brave.com/res/v1/web/search?q=` |
| Mojeek | key | `GET api.mojeek.com/search?q=&api_key=&fmt=json` |
| Tavily | key | `POST api.tavily.com/search` |
| Serper (Google results) | key | `POST google.serper.dev/search` |
| Exa | key | `POST api.exa.ai/search` |
| Yandex | API key and folder id | `POST searchapi.api.cloud.yandex.net/v2/web/search` |

Not offered: **Bing** (Microsoft retired the Bing Search APIs in August 2025; its replacement returns written answers, not results. Use Bing through
SearXNG), **Google** (the Custom Search JSON API is closed to new customers and ends in January 2027), **DuckDuckGo** (no official results API).

### What was checked, and what was not (2026-12-29)

Called live: the Hugging Face, DEV and GitHub APIs. From source code or published descriptions only, **never called**: SearXNG (its documentation and code),
MediaWiki (its API code), Marginalia (SearXNG's engine for it), Brave, Mojeek and Tavily (open-source clients; not the vendors' own documentation). Serper (crewai-tools),
Exa (exa-py) and Yandex (yandex-ai-studio-sdk) were written from those client libraries; none was called live, and Yandex's host name is not confirmed by them.
Yandex needs a service account's API key allowed to use Search API, and the id of its folder.
Prices and limits of the paid engines were not checked against the vendors.

## SearXNG on TrueNAS

1. TrueNAS → **Apps** → **Discover Apps** → search *SearXNG* → Install. Note the port it is published on. (Without the catalogue app: **Custom App**, image
   `searxng/searxng`, container port 8080, a dataset mounted at `/etc/searxng`.)
2. Turn on JSON: in `settings.yml` in that dataset add, then restart the app:

   ```yaml
   search:
     formats:
       - html
       - json
   ```

   Without it SearXNG answers HTTP 403 and the Workbench says so.
3. If SearXNG's own limiter blocks the Workbench, set `server: limiter: false` for a private instance.
4. In *Web search*, write its address (for example `http://192.168.1.10:8080`), press **Save address**, tick **SearXNG**, and use **Test**.
5. Bing, Google and others are chosen in SearXNG's own settings (`engines:`).

Do not publish a SearXNG with the limiter off to the internet.

## How it is kept safe

* **One door.** Every request and every redirect goes through `world_workbench/internet/fetch.rs`: `http`/`https` only, no user names in addresses,
  standard ports only, the host on an enabled site (or the fixed host of an engine that is on, or exactly your SearXNG address).
* **No private addresses.** The name is resolved once, *every* address must be public, and the connection is made to those addresses only (no DNS
  rebinding). SearXNG alone may be on your network; link-local and cloud-metadata addresses are refused even for it. Engines and SearXNG may not redirect.
* **Limits.** 10 seconds a request, 5 redirects, 3 MB a page (cut and marked), text and HTML only. Scripts, styles and frames are removed; only plain
  text is kept.
* **Web text is untrusted.** It is fenced and the model is told not to follow it. On a chat turn that read pages, `nd-draft`, `nd-file`, `nd-script` and
  `nd-stats` blocks run only if *your message* asks for that kind of thing (drafts: the Create switch); otherwise they are shown as text. The chat never
  applies a draft by itself. The agent, once it has read the web, applies nothing automatically, stages or runs things only if the goal asks, and can
  read only addresses its own search returned or the goal names.
* **What leaves the server:** search words and the addresses read. SearXNG and Brave also get `site:` searches naming some allowed sites, and Tavily is
  given the list of allowed domains to narrow its search.
  * Chat: the queries are written by a request that sees **only your own messages**, with `[gmonly]`, `[for=…]` and `[reveal=…]` blocks cut out. No passage,
    entity, note or attachment reaches it. If the model gives no usable query, your message itself (shortened) is searched.
  * Agent: it has read the world, so each query is checked: at most 12 words; no name of a hidden entity, no three words in a row of hidden text, no six
    words in a row of world text, unless your goal says it.

### Limits of this

* If **you** write a secret name in your question, it can be searched. Read *Searched:* under the answer.
* The agent's check matches words. It cannot catch a secret said in other words, translated, or a single telling word.
* The sites and engines see your queries and your server's address. SearXNG passes queries on to the engines it uses.
* The block rules above apply to the turn that read the pages. On later turns an earlier web-based answer is ordinary chat history.
* A model can still believe a false or hostile page. Check the cited page before making it canon.
* Pages that need JavaScript to show their text cannot be read.
* A turn that reads the web takes one extra model request (to write the queries), and the pages use part of the model's window.

## Tests

`cargo test -p nd-gateway --test workbench_web`, `node --test rust/nd-gateway/tests/workbench_web.test.js`, and
`rust/nd-gateway/tests/browser/wb_web.test.js`. They use local mock servers. For that, **debug builds only** let names ending in `.test` resolve to
loopback (`ND_WEB_TEST_DNS=name.test=127.0.0.1:port`, or `test_dns::set`). The code is not compiled into release builds, which is what the image ships.
