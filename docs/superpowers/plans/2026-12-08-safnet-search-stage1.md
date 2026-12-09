# SafNet Search, stage 1 — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** SafNet's own drop-styled search page (`safnet://search`, tabs Pages / Images / Videos, Shopping and Maps shown as "coming soon") backed by a local SearXNG service on each machine, as the default search.

**Architecture:** New package `safnet-search` in safyre-os runs SearXNG under gunicorn, socket-activated by a systemd **user** socket at `$XDG_RUNTIME_DIR/safnet-search.sock`. SafNet's `safnet:` scheme handler asks that socket for JSON (HTTP/1.0 over a Unix socket, off the main thread), drops blocked sites, renders HTML like the new tab page, and fetches thumbnails itself via `safnet://thumb`.

**Tech Stack:** Rust (gtk4 0.11, webkit6 0.6, serde_json, ureq 3), SearXNG (pinned commit), gunicorn, systemd user units, RPM/COPR (fedora-45 aarch64 + x86_64), bats.

**Spec:** `docs/superpowers/specs/2026-12-08-safnet-search-design.md`

## Global Constraints
- Two repos: `~/safnet` branch `search` (Tasks 3–6), `~/safyre-os` new branch `safnet-search` (Tasks 1–2). No push, no GitHub, no COPR without the owner's OK.
- No Safyre server, no paid keys, no API keys at all.
- The service listens only on the Unix socket; never a TCP port.
- No answer boxes / infoboxes / AI anything on the page.
- `safnet:` pages load nothing from outside: CSP as strict as newtab's, thumbnails only via `safnet://thumb`.
- Result links go straight to the result URL; only `http://`/`https://` links are rendered.
- Sites on the user's block list (and their subdomains) never appear.
- Normal windows: searches go into history. Private windows: nothing saved.
- Existing `search` pref values keep working; only no pref → SafNet search.
- Copy (exact): page title `"<query> — SafNet search"`; empty page title `"SafNet search"`; tabs `Pages`, `Images`, `Videos`, `Shopping`, `Maps`; Shopping/Maps body `"Coming soon."`; service missing/failing note `"SafNet search isn't answering right now."` with link text `"Search DuckDuckGo instead"`; no results `"Nothing found for <query>."`; next link `"More results"`; choice label `"SafNet search"`.
- Rust: `unsafe_code = "deny"` stays; add no new crates (use std `UnixStream`).
- SearXNG pin: start at commit `41017942909eb759cf3f0ed820d7b8001582ef0a`.

## Review Focus
1. Queries with `& # % + ?`, quotes, spaces, emoji, non-Latin text: reach SearXNG intact and show back escaped. → Task 3 `encodes_query`, Task 4 `escapes_query_everywhere`.
2. Service not installed / socket missing / SearXNG slow (>10 s) or returns garbage: the page shows the not-answering note, the browser never freezes. → Task 3 `missing_socket_is_error`, `garbage_is_error`, `timeout_is_error`; Task 5 runs off the main thread.
3. Hostile results: `javascript:`/`data:` URLs, HTML in titles/snippets, blocked site on a subdomain. → Task 4 `drops_non_web_links`, `drops_blocked_subdomain`, `escapes_query_everywhere`.
4. Thumbnail that is huge, not an image, a redirect to `file:`, or slow. → Task 5 `thumb_rejects_*`.
5. Private window search leaking into history. → Task 6 `records_search_only_when_not_private`.

---

### Task 1: `safnet-search` package (safyre-os)

**Files:**
- Create: `packages/safnet-search/safnet-search.spec`
- Create: `packages/safnet-search/fetch-sources.sh` (pattern: `packages/safnet/fetch-sources.sh`)
- Create: `packages/safnet-search/settings.yml`
- Create: `packages/safnet-search/safnet-search` (wrapper, installed to `/usr/libexec/safnet-search/run`)
- Create: `packages/safnet-search/safnet-search.socket`, `safnet-search.service`, `80-safnet-search.preset`
- Test: `tests/package/search.bats` (and add the package to `tests/in-container.sh` the way others are)

**Interfaces:**
- Produces: user socket `%t/safnet-search.sock` (`ListenStream=%t/safnet-search.sock`, `SocketMode=0600`); HTTP endpoints `GET /search?q=<q>&format=json&categories=<general|images|videos>&pageno=<n>` and `GET /config`.

- [ ] **Step 1: Write the failing bats test** `tests/package/search.bats`:
  - `rpm -q safnet-search` succeeds; `/usr/lib/systemd/user/safnet-search.socket` exists; preset file contains `enable safnet-search.socket`.
  - With the service run directly by the wrapper on a temp socket (`SAFNET_SEARCH_SOCKET=$BATS_TMPDIR/s.sock /usr/libexec/safnet-search/run &`), `curl --unix-socket … http://l/config` returns JSON whose enabled engine names are exactly the `keep_only` list from settings.yml (offline-safe check).
  - `curl … http://l/` (HTML UI) is not required; `ss -ltn` shows no new TCP listener.
  - The secret file `$XDG_STATE_HOME/safnet-search/secret` is created mode 600 and reused on second start.
- [ ] **Step 2:** `make test-packages` → FAIL (package missing).
- [ ] **Step 3: fetch-sources.sh** downloads SearXNG at the pinned commit (GitHub archive, sha256-checked, same structure/override env `SAFNET_SEARCH_LOCAL_SRC` as safnet's) and a pinned wheelhouse (exact versions + sha256 per wheel, both `aarch64` and `x86_64` manylinux) for each dependency Fedora 45 lacks or ships too old. Known missing: `curl_cffi==0.17.0`. Try Fedora's packages for every other requirement first (`dnf` versions checked 2026-12-08: msgspec 0.19, whitenoise 6.4, lxml 6.1, certifi 2026.01 are older than pinned); bundle a wheel only for those whose import or `/config` test fails.
- [ ] **Step 4: spec**: `Requires:` the Fedora python3 packages used + `python3-gunicorn`; bundled wheels installed under `/usr/lib/safnet-search/vendor` (`PYTHONPATH`), SearXNG under `/usr/lib/safnet-search/searx`; `Provides: bundled(python3dist(...))` per wheel; license = SearXNG AGPL-3.0-or-later plus bundled licenses. `%post`/`%preun` use `%systemd_user_post`/`%systemd_user_preun safnet-search.socket`.
- [ ] **Step 5: settings.yml**: `use_default_settings: {engines: {keep_only: [bing, google, brave, mojeek, qwant, bing images, google images, qwant images, bing videos, google videos, qwant videos]}}`; `search.formats: [json]`; `server.limiter: false`, `server.image_proxy: false`, `server.public_instance: false`; `general.enable_metrics: false`; `search.safe_search: 0`; `ui` untouched. Builder may swap engines that fail the build check for others in the same category.
- [ ] **Step 6: wrapper** (`run`): makes `${XDG_STATE_HOME:-~/.local/state}/safnet-search/secret` (umask 077, 32 random bytes base64) if missing; exports `SEARXNG_SECRET`, `SEARXNG_SETTINGS_PATH=/usr/share/safnet-search/settings.yml`, `PYTHONPATH`; execs `gunicorn --access-logfile /dev/null --workers 1 --threads 4 searx.webapp:app`, binding `unix:$SAFNET_SEARCH_SOCKET` when that's set, else relying on systemd socket activation (gunicorn reads `LISTEN_FDS`).
- [ ] **Step 7:** `make lint test-packages` → PASS.
- [ ] **Step 8: Commit** `feat: safnet-search package (local SearXNG on a user socket)`.

### Task 2: update + smoke script (safyre-os)

**Files:**
- Create: `scripts/update-safnet-search.sh`
- Create: `packages/safnet-search/safnet-search-check` (installed to `/usr/bin/safnet-search-check`)
- Test: `tests/scripts/update-search.bats`

**Interfaces:**
- Consumes: Task 1 `fetch-sources.sh` variables `commit=` / `sha256=` lines and spec `Release:`.
- Produces: `update-safnet-search.sh [<commit>]` (default: SearXNG `master` HEAD via `git ls-remote`); `safnet-search-check` exits 0 iff a live `q=weather&format=json` search over the user socket returns ≥1 result per tab category, printing per-category counts.

- [ ] **Step 1: failing bats**: on a copy of the package dir with a stubbed fetch (env `UPDATE_SEARCH_FETCH=<fake tarball>`), the script rewrites `commit=` and `sha256=` to the new values and bumps the date/shortcommit in `Release:`; a no-op when already at that commit (exit 0, files unchanged).
- [ ] **Step 2:** run → FAIL.
- [ ] **Step 3:** implement both scripts (shellcheck-clean; the update script ends by printing "now run: make srpms SPECS=packages/safnet-search/safnet-search.spec, install, then safnet-search-check").
- [ ] **Step 4:** `make lint test-scripts` → PASS.
- [ ] **Step 5: Commit** `feat: script to move safnet-search to a newer SearXNG`.

### Task 3: search client (safnet)

**Files:**
- Create: `src/search.rs` (add `pub mod search;` in `src/lib.rs`)
- Test: in-module `#[cfg(test)]` (project style) + fixtures `tests/fixtures/search-{general,images,videos}.json` (trimmed real SearXNG output)

**Interfaces:**
- Produces:
  - `pub enum Tab { Pages, Images, Videos, Shopping, Maps }` with `Tab::from_param(&str) -> Tab` (unknown → Pages), `Tab::param(self) -> &'static str` (`"pages"|"images"|"videos"|"shopping"|"maps"`), `Tab::category(self) -> Option<&'static str>` (`general|images|videos`, None for Shopping/Maps).
  - `pub struct Hit { pub url: String, pub title: String, pub snippet: String, pub thumb: Option<String>, pub duration: Option<String> }`
  - `pub fn socket_path() -> PathBuf` = `glib::user_runtime_dir().join("safnet-search.sock")`
  - `pub fn query(socket: &Path, q: &str, tab: Tab, page: u32) -> anyhow::Result<Vec<Hit>>` (blocking; 10 s read/write timeout)
  - `pub fn parse(json: &str, tab: Tab) -> anyhow::Result<Vec<Hit>>`

- [ ] **Step 1: failing tests**: `parse_general` (fixture → first Hit url/title/snippet = fixture's `url`/`title`/`content`), `parse_images` (`thumb` = `thumbnail_src`, falling back to `img_src`), `parse_videos` (`thumb` = `thumbnail`, `duration` = `length`), `garbage_is_error` (`parse("<html>", Tab::Pages)` is Err), `encodes_query` (request line for `q="a&b #c+ü"`, page 2, Images is `GET /search?q=a%26b%20%23c%2B%C3%BC&format=json&categories=images&pageno=2 HTTP/1.0` — expose `fn request_line(q, tab, page) -> String`), `query_over_socket` (test spawns a `UnixListener` in a tempdir replying `HTTP/1.0 200 OK\r\n\r\n<fixture>`; `query` returns the parsed hits), `missing_socket_is_error`, `non_200_is_error`, `timeout_is_error` (listener accepts and never replies; use a `query_with_timeout(socket, q, tab, page, Duration)` inner fn, `query` calls it with 10 s).
- [ ] **Step 2:** `cargo test --lib search` → FAIL.
- [ ] **Step 3:** implement; HTTP/1.0 so the reply ends at EOF; split head/body at `\r\n\r\n`; status from the first line.
- [ ] **Step 4:** `cargo test --lib search` → PASS; `cargo clippy` clean.
- [ ] **Step 5: Commit** `feat: search client for the local SafNet search service`.

### Task 4: results page (safnet)

**Files:**
- Create: `src/search_page.rs`, `data/search.css` (drop style; reuse newtab.css colours, light + dark)
- Test: in-module

**Interfaces:**
- Consumes: Task 3 `Tab`, `Hit`; `newtab::escape`; `blocking::blocked_target(uri, &HashSet<String>) -> Option<String>`.
- Produces:
  - `pub struct SearchReq { pub q: String, pub tab: Tab, pub page: u32 }`
  - `pub fn parse_uri(uri: &str) -> Option<SearchReq>` for `safnet://search?q=…&tab=…&p=…` (percent-decoded, `+` = space, page ≥1 default 1; missing q → `q=""`)
  - `pub fn uri(q: &str, tab: Tab, page: u32) -> String` (inverse; omits `tab=pages` and `p=1`)
  - `pub fn query_of(url: &str) -> Option<String>` (the q of a search URI, for the bar)
  - `pub fn html(req: &SearchReq, hits: Option<&anyhow::Result<Vec<Hit>>>, blocked: &HashSet<String>) -> String` (`None` = Shopping/Maps or empty query)
  - `pub fn thumb_uri(url: &str) -> String` = `safnet://thumb?url=<percent-encoded>`

- [ ] **Step 1: failing tests**: `uri_round_trips` (for queries from Review Focus 1, all tabs, pages 1 and 3), `escapes_query_everywhere` (`q="<b>\"x"` never appears raw in output), `drops_non_web_links` (Hit with `javascript:alert(1)` and `data:` url absent), `drops_blocked_subdomain` (blocked `{"bad.com"}`, hit `https://m.bad.com/x` absent, `https://good.com` present), `no_outside_resources` (every `src=` in images output starts with `safnet://thumb?`; CSP meta present and equals newtab's plus `img-src safnet:`), `tabs_link_same_query` (each tab link = `uri(q, tab, 1)`, current tab marked `aria-current="page"`), `error_shows_note` (Err → `"SafNet search isn't answering right now."` + link `https://duckduckgo.com/?q=<encoded q>` text `"Search DuckDuckGo instead"`), `empty_shows_nothing_found`, `more_results_link` (non-empty hits → `uri(q, tab, page+1)` with text `"More results"`), `coming_soon` (Shopping/Maps → `"Coming soon."`), `title` (`"<q> — SafNet search"`, escaped; empty q → `"SafNet search"`).
- [ ] **Step 2:** `cargo test --lib search_page` → FAIL.
- [ ] **Step 3:** implement. Layout per spec sketch: search form (`<form action="safnet://search">`, input `name=q`, hidden `tab`), tab row, results. Images: thumbnail grid; each thumbnail links to `#i<n>`, a `:target` overlay shows it larger with a link to the page (no JS). Videos: thumbnail, title, duration, site. Pages: title, site (`site::host_of`), snippet. No scripts at all.
- [ ] **Step 4:** PASS; clippy clean.
- [ ] **Step 5: Commit** `feat: drop-styled search results page`.

### Task 5: serve `safnet://search` and `safnet://thumb` off the main thread (safnet)

**Files:**
- Modify: `src/web.rs` (`register_newtab` → rename `register_pages`; update caller `src/app.rs:221`)
- Create: `src/thumb.rs`
- Test: in-module (`thumb.rs` pure checks; scheme wiring verified manually, Step 5)

**Interfaces:**
- Consumes: Task 3 `search::{query, socket_path}`, Task 4 `search_page::{parse_uri, html}`, `store.blocked()`.
- Produces: `pub fn thumb::check_url(url: &str) -> Option<String>` (http/https only), `pub fn thumb::fetch(url: &str) -> anyhow::Result<(Vec<u8>, String)>` (bytes, content-type).

- [ ] **Step 1: failing tests**: `thumb_rejects_non_web` (`file:`, `safnet:`, `data:`, `ftp:` → None), `thumb_rejects_non_image` / `thumb_rejects_huge` / `thumb_rejects_redirect_to_file` via a pure `fn accept(content_type: &str, len: Option<u64>) -> bool` (image/* only, ≤ 2 MiB) and ureq configured with `max_redirects(3)`, https/http only, 8 s timeout, no cookies, no `Referer`, generic `User-Agent: SafNet`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** implement. In the scheme handler, for `safnet://search…` and `safnet://thumb?url=…`: do the blocking work with `gio::spawn_blocking`, then `req.finish(...)` back on the main context via `glib::spawn_future_local`. Search needs no network work for Shopping/Maps/empty q (render at once). Blocked set read from `store.blocked()` on the main thread before spawning. Thumbnail of a blocked site → error (not fetched).
- [ ] **Step 4:** `cargo test --lib` PASS; clippy clean.
- [ ] **Step 5: Manual check** (real service from Task 1 installed locally): type `rust gtk` → results; Images and Videos show thumbnails; stop the socket (`systemctl --user stop safnet-search.socket safnet-search.service`, remove sock) → note appears; window stays responsive while a search loads.
- [ ] **Step 6: Commit** `feat: serve search and thumbnails off the main thread`.

### Task 6: default search, history, address bar (safnet)

**Files:**
- Modify: `src/address.rs` (`Search::SafNet`, `from_pref`, `url_for`, tests)
- Modify: `src/panels.rs:35` (`SEARCH_CHOICES`: add `("SafNet search", "safnet")` first; checkmark when pref is None)
- Modify: `src/window.rs:43` (`records_visit`) and wherever the visit title is taken (search page title already correct from Task 4)
- Modify: `src/chrome/field.rs:25`, `src/chrome/geom.rs:28` (bar shows the query on a search page)

**Interfaces:**
- Consumes: Task 4 `search_page::{uri, query_of}`.

- [ ] **Step 1: failing tests**: `search_from_pref` updated: `None` → `safnet://search?q=q`, `Some("safnet")` → same, `Some("ddg")` stays DuckDuckGo, unknown → DuckDuckGo (unchanged); `records_search_only_when_not_private` (`records_visit(false, "safnet://search?q=x")` true; private false; `safnet://newtab` still false); `bar_shows_query` (`address_parts("safnet://search?q=rust%20gtk")` → `("", "")` stays, and new `geom::bar_text(url) -> String` gives `"rust gtk"` for search URIs, `""` for other safnet pages, the url otherwise); panel test: no pref → "✓ SafNet search".
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** implement; field.rs uses `bar_text`.
- [ ] **Step 4:** `cargo test --lib` all PASS (88+ existing); clippy clean.
- [ ] **Step 5: Manual check:** fresh profile → bar search goes to SafNet search; "Search engine…" shows ✓ SafNet search; choosing DuckDuckGo still works; a search appears in suggestions after; private window search doesn't.
- [ ] **Step 6:** README: replace DuckDuckGo default mention with a short "Search" section (local SearXNG, no server, engines asked). Commit `feat: SafNet search is the default search`.

### After the tasks (needs owner OK, not part of execution)
Ship: push safnet `search`→main, pin it in `packages/safnet` (Release bump, sha256, `Requires: safnet-search`), merge safyre-os `safnet-search`, add COPR package `safnet-search`, build.
