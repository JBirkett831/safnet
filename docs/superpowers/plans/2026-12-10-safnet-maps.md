# SafNet Maps Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Maps tab on `safnet://search` becomes SafNet's own black-and-white "Paper" map with place search; picking a place ripples on the map and a round place drop rises out of that spot as its own window on the meniscus desk; areas can be saved for offline use.

**Architecture:** MapLibre GL JS is vendored into SafNet and served, with style A, glyphs, tiles and place data, by SafNet's `safnet:` scheme handler under `safnet://maps/…` (the page fetches nothing from outside; Rust fetches OpenFreeMap tiles and Nominatim details with no cookies or referrer). Place search goes through the local SearXNG (`safnet-search`, category `map`). Each selected place opens a small SafNet "place" window; SafNet tells meniscus the clicked point with a new motion-socket line `rise <n> <x> <y>`, and meniscus plays a new Rise motion for that window instead of Travel.

**Tech Stack:** Rust (gtk4 0.11, webkit6 0.6, serde_json, ureq 3), MapLibre GL JS 5.x (vendored), OpenMapTiles schema via OpenFreeMap, Nominatim lookup, SearXNG `openstreetmap`/`photon` engines, Smithay (meniscus), RPM/COPR.

**Spec:** `docs/superpowers/specs/2026-12-10-safnet-maps-design.md` (binding, incl. "Calls made after the builder check"); parent `docs/superpowers/specs/2026-12-08-safnet-search-design.md`; style mockup `.superpowers/brainstorm/mockups/map-style.html` (figure A).

## Global Constraints
- Repos/branches: `~/safnet` branch `maps` (Tasks 1–3, 5–8, 10–12); `~/meniscus` branch `maps` (Task 9); `~/safyre-os` branch `safnet-maps` (Task 4). No push, no GitHub, no COPR without the owner's OK (Ship sections are top-level work, not subagent work).
- Every commit ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Commit gate (safnet and meniscus): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (safnet: `cargo test --lib`) all pass. `unsafe_code = "deny"` stays in safnet; no new crates in safnet.
- No Safyre server, no API keys. The page itself contacts nothing outside `safnet:`: every tile, glyph, place and detail fetch is done by Rust.
- Outside hosts Rust may fetch for maps (https only, no redirects followed, no cookies, no `Referer`): `tiles.openfreemap.org` (tiles + TileJSON) and `nominatim.openstreetmap.org` (details). Anything else is refused. User-Agent: `SafNet (+https://github.com/JBirkett831/safnet)` (owner OK 2026-12-10).
- Style A only, no colour: every colour in the style and map page is a grey (r = g = b). Values (from mockup A): land `#fafaf8`; water `#e3e3e1`; park = dot pattern (6 px cell, dot radius 0.8, `#bbbbbb`, on land); buildings fill `#ececea`, outline `#d6d6d4` 0.6 px; minor streets `#bdbdbb` (2 px at z16); main roads `#111111` (3.5 px at z16); labels `#111111`; park labels italic `#666666`; water labels italic `#777777`, uppercase, letter spacing 0.2 em.
- Result drop (mockup `#dot`): 11 px circle, radial gradient at 38 %/32 %: `#ffffff` 0.95 → `#eeeeee` 0.75 @55 % → `#9a9a9a` 0.85 @85 % → `#222222` 0.95 @100 %; 1 px `#111111` rim; highlight dot r 1.6 `#ffffff` at (−1.8, −2). Selected result: same body as the mockup `#pin`, with `#soft` shadow (0 3px 3px rgba(0,0,0,.25)).
- Ripple: three 1 px `#111111` rings from the point, radius 0 → 48 px, opacity 0.6 → 0, 600 ms each, started 0/120/240 ms apart.
- Copy (exact): Maps search placeholder `Search places`; no results `Nothing found for <query>.`; service down: the existing `SafNet search isn't answering right now.` note; place actions `Open website`, `Copy address`, `Show on map`; save button `Save this region`; estimate `Save about <N> MB (<T> map pieces)?` with buttons `Save` / `Cancel`; too big `Zoom in to save a smaller area.`; list heading `Saved regions`; remove button `×` (aria-label `Remove <name>`).
- Place identity = OSM type letter + id (`N123`, `W45`, `R6`); one place window per (private, id).
- SafNet window numbers (for `shape`/`rise`) come from `App::next_number` for browser **and** place windows, in creation order (meniscus numbers an app's parentless windows in mapping order).
- Private windows save nothing to disk: no last map view, no saved regions (button hidden), no history.
- Fallback session (no motion socket): everything works, place windows simply appear.

## Review Focus
1. Hostile or odd OSM data (names with `</script>` or HTML, `website=javascript:…`, missing tags) → shown escaped, only http(s) websites linked, missing fields left out. → Task 6 `places_json_cannot_close_script`, `maps_js_never_uses_inner_html`; Task 7 `place_page_escapes_everything`, `website_must_be_web`, `missing_fields_left_out`.
2. Offline or slow outside services (OpenFreeMap down, Nominatim slow/refusing) → the page and place drop still open, nothing freezes, saved regions still draw. → Task 2 `tilejson_falls_back_to_saved_copy`, Task 7 `details_failure_still_renders_seed`, Task 11 `saved_tile_served_without_network`.
3. A web page reaching `safnet://maps/…` actions (select, act, view, region) → refused unless the requesting view shows our own page. → Task 2 `endpoint_allowed_only_from_our_pages`.
4. Private windows leaking (view saved, region saved, place drop shared with a normal window, website opened in a normal window) → Task 6 `private_page_saves_nothing`, Task 8 `place_key_separates_private`, `website_tab_goes_to_opener_or_same_kind`.
5. Rapid repeat selection / many places → one drop per place, Nominatim at most 1 request/s, out-of-range tile numbers refused. → Task 8 `select_same_place_presents_existing`, Task 7 `lookups_are_spaced`, Task 2 `tile_req_rejects_out_of_range`.

---

## Stage 1 — Map page in style A, place search, result drops, ripple

### Task 1: WebGL / MapLibre check in SafNet (safnet `maps`) — GATE

**Files:**
- Create: `data/maps/maplibre-gl.js`, `data/maps/maplibre-gl.css`, `data/maps/LICENSE.maplibre.txt`, `data/maps/VERSION` (one line: `maplibre-gl <version> sha256:<tarball sha256>`)
- Create: `src/maps/mod.rs` (add `pub mod maps;` to `src/lib.rs`), `src/maps/spike.html` (debug builds only)
- Modify: `src/web.rs` `register_pages` (route `safnet://maps/` before `search_page::parse_uri`)

**Interfaces:**
- Produces: `pub enum MapsReq { Asset(&'static str /*name*/), Spike, … }` (later tasks add variants), `pub fn maps::parse(uri: &str) -> Option<MapsReq>` for URIs starting `safnet://maps/`; `pub fn maps::asset(name: &str) -> Option<(&'static [u8], &'static str /*content type*/)>` serving `maplibre-gl.js` (`text/javascript`), `maplibre-gl.css` (`text/css`); `pub const maps::CSP: &str` (the Maps page policy, settled here).

- [ ] **Step 1: Vendor MapLibre.** Download the npm tarball of the newest `maplibre-gl` 5.x release that is at least two weeks old (5.6.0 or later) into the scratchpad, check its sha256, copy `dist/maplibre-gl.js`, `dist/maplibre-gl.css`, `LICENSE.txt` into `data/maps/`, write `VERSION`. Embed with `include_bytes!`.
- [ ] **Step 2: Failing tests** in `src/maps/mod.rs`: `parses_assets` (`parse("safnet://maps/maplibre-gl.js") == Some(MapsReq::Asset("maplibre-gl.js"))`), `unknown_maps_path_is_none` (`safnet://maps/../search`, `safnet://maps/x.js` → None), `search_uri_is_not_maps` (`parse("safnet://search?q=a&tab=maps") == None`). Run `cargo test --lib maps` → FAIL.
- [ ] **Step 3: Implement** `parse`/`asset` and the routing in `web.rs` (`finish_bytes` with the asset's content type). Spike: in debug builds only (`cfg!(debug_assertions)`), `safnet://maps/spike` serves `spike.html` (with `<meta http-equiv="Content-Security-Policy" content="{CSP}">`) and `safnet://maps/spike.geojson` (one polygon). The spike page loads `safnet://maps/maplibre-gl.js`/`.css`, makes a map with a style holding one `background` (`#fafaf8`) and one `fill` layer whose GeoJSON **source is the URL** `safnet://maps/spike.geojson` (so a worker fetches from `safnet:`), and sets `document.title` to `MAPS-OK webgl2=<bool> features=<n>` on the first `idle` with `querySourceFeatures` > 0, or `MAPS-FAIL <message>` on `error` / after 15 s. Start with `CSP = "default-src 'none'; style-src 'unsafe-inline' safnet:; script-src safnet:; worker-src blob:; child-src blob:; img-src safnet: data: blob:; connect-src safnet:"`.
- [ ] **Step 4: Run the check.** `cargo build`, then (so a running SafNet doesn't take the launch) `dbus-run-session -- env SAFNET_DEBUG=1 ./target/debug/safnet safnet://maps/spike 2>&1 | grep -m1 'title "MAPS'` under a live meniscus/Wayland session, and an offscreen picture: `~/meniscus/target/release/meniscus --backend offscreen --shot-after 8 --scale 2 --out /tmp/claude-1000/maps-spike.png -- dbus-run-session -- ~/safnet/target/debug/safnet safnet://maps/spike`; look at the PNG (pale land, grey polygon).
  Allowed adjustments while getting `MAPS-OK` (record each in the commit message): the CSP set; `security_manager().register_uri_scheme_as_cors_enabled("safnet")` / `register_uri_scheme_as_secure("safnet")` with `Access-Control-Allow-Origin: safnet://search` on `safnet://maps/` replies only; MapLibre's `setWorkerUrl` with the CSP build.
  **Stop rule:** if the result is `MAPS-FAIL`, no title appears, or the picture shows no map, do **not** invent a fallback (no raster map, no other library). Report the title/console text and what was tried to the controller and stop. If the check can't be seen headless (no Wayland/GPU for WebKit in this session), the controller asks the top-level session to have the owner run Step 4's first command on the Mac and read back the title line.
- [ ] **Step 5:** Commit gate; commit `feat: MapLibre runs in SafNet (vendored <version>, maps CSP)`.

### Task 2: Tiles, glyphs and the maps endpoints (safnet `maps`)

**Files:**
- Create: `src/maps/net.rs` (shared outside fetch), `src/maps/tiles.rs`, `src/maps/glyphs.rs` (generated index), `data/maps/glyphs/Noto Sans Regular/<range>.pbf`, `data/maps/glyphs/Noto Sans Italic/<range>.pbf`, `data/maps/LICENSE.noto.txt`, `tools/make-glyphs.sh`
- Modify: `src/maps/mod.rs`, `src/web.rs`

**Interfaces:**
- Produces:
  - `pub fn net::get(url: &str, max_bytes: usize, timeout: Duration) -> anyhow::Result<Vec<u8>>` — https only, host ∈ `ALLOWED_HOSTS = ["tiles.openfreemap.org", "nominatim.openstreetmap.org"]`, `max_redirects(0)` (a redirect is an error), UA from Global Constraints, `crate::blocking::tls_config()`, gzip decoded.
  - `pub struct TileReq { pub z: u8, pub x: u32, pub y: u32 }`; `MapsReq::TileJson`, `MapsReq::Tile(TileReq)`, `MapsReq::Glyphs { stack: String, range: String }` for `safnet://maps/tiles.json`, `safnet://maps/tiles/<z>/<x>/<y>.pbf`, `safnet://maps/glyphs/<stack>/<start>-<end>.pbf`.
  - `pub fn tiles::rewrite_tilejson(json: &str) -> anyhow::Result<(String /*for the page*/, String /*upstream tile template*/)>` — page copy has `tiles: ["safnet://maps/tiles/{z}/{x}/{y}.pbf"]`; Err unless every upstream template starts `https://tiles.openfreemap.org/` and holds `{z}/{x}/{y}`.
  - `pub type Fetch = Box<dyn Fn(&str) -> anyhow::Result<Vec<u8>> + Send + Sync>`; `pub struct tiles::Source` built by `Source::new(data_dir: PathBuf, fetch: Fetch)` (production fetch = `net::get`; tests inject one) (Send + Sync; TileJSON cached 1 h in memory and written to `<data>/maps/tilejson.json`), `fn tilejson(&self) -> Result<String>`, `fn tile(&self, t: TileReq) -> Result<Vec<u8>>` (≤ 4 MiB, 10 s).
  - `pub fn glyphs::get(stack: &str, range: &str) -> Option<&'static [u8]>`; `pub const glyphs::STACKS: [&str; 2] = ["Noto Sans Regular", "Noto Sans Italic"]`.
  - `pub enum Endpoint { Select, Act, View, Region }` and `pub fn maps::endpoint_allowed(view_uri: Option<&str>, e: Endpoint) -> bool`: Select/View/Region only when the view shows `safnet://search?…tab=maps…` (via `search_page::parse_uri`); Act only when it shows `safnet://place?…`.

- [ ] **Step 1: Glyphs.** `tools/make-glyphs.sh` builds MapLibre glyph PBFs (256-codepoint ranges; ranges with no glyphs skipped) from the font `fc-match system-ui` gives (Noto Sans) Regular and Italic, using `build_pbf_glyphs` from the `pbf_font_tools` crate installed into the scratchpad (`cargo install --root <scratchpad>`; not a SafNet dependency), and writes `src/maps/glyphs.rs` = `pub const GLYPHS: &[(&str, &str, &[u8])] = &[("Noto Sans Regular", "0-255", include_bytes!(…)), …];`. Commit the PBFs, the generated file and the OFL licence.
- [ ] **Step 2: Failing tests:** `tile_req_parses` (`safnet://maps/tiles/14/8185/5448.pbf` → `TileReq{z:14,x:8185,y:5448}`), `tile_req_rejects_out_of_range` (z 15; x or y ≥ 2^z; negative; non-digits; `..`, `%2e%2e`, extra segments → None), `glyph_req_decodes_stack` (`glyphs/Noto%20Sans%20Regular/0-255.pbf`), `glyphs_cover_basic_latin` (both stacks have `0-255`), `rewrite_tilejson_points_at_safnet` (fixture `tests/fixtures/openfreemap-planet.json`, captured live: page copy's `tiles` is exactly the safnet template, upstream = fixture template), `tilejson_rejects_other_hosts` (template on `https://evil.example/` or `http://tiles.openfreemap.org/` → Err), `net_refuses_other_hosts` (`net::get("https://example.com/x", …)` Err without connecting), `tilejson_falls_back_to_saved_copy` (`Source::new(tmp, failing_fetch)` with a saved `tilejson.json` → Ok, page copy as above), `endpoint_allowed_only_from_our_pages` (`https://a.com` → false for all; `safnet://search?q=x` (pages tab) → false; `safnet://search?q=x&tab=maps` → Select/View/Region true, Act false; `safnet://place?id=N1` → Act only; None → false). Run → FAIL.
- [ ] **Step 3: Implement.** Scheme handler: tiles/TileJSON fetched with `gio::spawn_blocking` like `serve_thumb`, content types `application/json` / `application/x-protobuf`; glyphs served at once; failures → `finish_error` (MapLibre leaves the tile blank). `Source` lives in an `Arc` created in `register_pages` with `<data>` = `glib::user_data_dir()/safnet`.
- [ ] **Step 4:** Commit gate; commit `feat: map tiles and glyphs through SafNet's own handler`.

### Task 3: Style A (safnet `maps`)

**Files:**
- Create: `data/maps/style.json`, served as `safnet://maps/style.json` (`MapsReq::Asset("style.json")`)
- Test: `src/maps/mod.rs` tests

**Interfaces:**
- Consumes: Task 2 source URL `safnet://maps/tiles.json`, glyphs `safnet://maps/glyphs/{fontstack}/{range}.pbf`, `glyphs::STACKS`.
- Produces: style with source id `openmaptiles`, image name `safnet-dots` (added by the page, Task 6), no `sprite`.

- [ ] **Step 1: Failing tests:** `style_is_valid` (parses; `version == 8`; layer ids unique; every layer's `source` exists; every `source-layer` ∈ OpenMapTiles layers {water, waterway, landcover, landuse, park, building, transportation, transportation_name, place, water_name, boundary}), `style_has_no_colour` (every string value matching `#rgb`/`#rrggbb`/`rgb(a)(…)` anywhere in the JSON is a grey), `style_uses_palette` (background `#fafaf8`; layer `water` fill `#e3e3e1`; `park` `fill-pattern` `safnet-dots`; `building` fill `#ececea` / outline `#d6d6d4`; `road-main` line `#111111` filtered to class ∈ {motorway, trunk, primary}; `road-minor` `#bdbdbb` for {secondary, tertiary, minor, service}), `style_fonts_are_bundled` (every `text-font` stack ∈ `glyphs::STACKS`). Run → FAIL.
- [ ] **Step 2: Write `style.json`.** Layers bottom to top: background; water (+ waterway lines `#e3e3e1`); landcover wood/grass and `park` → dots pattern; building (z14+); path/track (z15+, `#d6d6d4` 0.75 px dashed [2,2]); road-minor (width interpolate z12 0.5 → z16 2 → z18 6); road-main (z5 0.6 → z16 3.5 → z18 9); boundary admin_level ≤ 2 (`#bdbdbb`, dashed [3,2]); labels: water_name (Italic, `#777777`, uppercase, `text-letter-spacing` 0.2), park names (Italic, `#666666`), transportation_name (Regular `#111111`, `symbol-placement: line`), place (city/town/village/suburb, Regular `#111111`, halo `#fafaf8` 1.5). No POI icons.
- [ ] **Step 3:** Tests PASS; commit gate; commit `feat: Paper map style`.

### Task 4: Map engines in the search service (safyre-os `safnet-maps`)

**Files:**
- Modify: `packages/safnet-search/settings.yml`, `packages/safnet-search/safnet-search-check`, `packages/safnet-search/safnet-search.spec` (Release bump + changelog)
- Test: `tests/package/search.bats`

**Interfaces:**
- Produces: `GET /search?q=<q>&format=json&categories=map` over `%t/safnet-search.sock` returning results with `latitude`, `longitude`, `osm: {type, id}`, `title`, `address`.

- [ ] **Step 1: Failing test:** in `search.bats`, `safnet-search-check` output includes a `map:` line (offline-safe variant: `/config` lists `openstreetmap` and `photon` enabled in category `map`). Run `make test-packages` → FAIL.
- [ ] **Step 2:** add `openstreetmap` and `photon` to `keep_only`; add `- name: photon\n    disabled: false` (and the same for `openstreetmap` if upstream disables it) under `engines:`; add `map` to the check's category loop.
- [ ] **Step 3: Live builder check** (as stage 1 did): install the built package locally, `safnet-search-check` → `map: N results` with N ≥ 1 for `weather`; also `q=cafe bristol`. Keep only engines that answer; note which in the settings comment with the date. Save one trimmed real `categories=map` reply as `~/safnet/tests/fixtures/search-map.json` (used by Task 5; committed there).
- [ ] **Step 4:** `make lint test-packages` → PASS; commit `feat: safnet-search answers place searches (OpenStreetMap, Photon)`.

### Task 5: Place search results (safnet `maps`)

**Files:**
- Create: `src/maps/places.rs`, `tests/fixtures/search-map.json` (from Task 4)
- Modify: `src/search.rs` (`Tab::Maps.category() == Some("map")`; split `query_starting` into `query_json_starting` + parse), `src/web.rs` `serve_search`

**Interfaces:**
- Produces:
  - `pub struct OsmId { pub kind: char /*'N'|'W'|'R'*/, pub id: u64 }` with `Display` (`N123`) and `pub fn OsmId::parse(&str) -> Option<OsmId>`
  - `pub struct Place { pub id: OsmId, pub name: String, pub lat: f64, pub lon: f64, pub address: String }`
  - `pub fn places::parse(json: &str) -> anyhow::Result<Vec<Place>>`
  - `pub fn search::query_json_starting(socket: &Path, q: &str, tab: Tab, page: u32, start: impl FnOnce() -> Result<()>) -> Result<String>`; `query_starting` keeps its signature and behaviour.

- [ ] **Step 1: Failing tests:** `parse_map_fixture` (first place's id/name/lat/lon equal the fixture's `osm`, `title`, `latitude`, `longitude`; `address` = fixture address joined as `"<house_number> <road>, <locality>, <postcode>, <country>"` with missing parts and their commas left out), `drops_places_without_coords_or_osm_id`, `drops_non_finite_or_out_of_range_coords` (lat ∉ [−90, 90], lon ∉ [−180, 180]), `dedups_by_osm_id` (same id from both engines → one, first kept), `osm_id_round_trips` (`N123`, `W1`, `R99`; `X1`, `N`, `N-1`, `N1x` → None), `all_engines_failing_is_error` (unresponsive fixture → Err as for other tabs), `tab_params` updated (`Tab::Maps.category() == Some("map")`), existing `search` tests unchanged. Run → FAIL.
- [ ] **Step 2:** Implement. `serve_search`: Maps with a non-empty query asks category `map` on the worker thread and parses with `places::parse`; Shopping keeps "Coming soon.".
- [ ] **Step 3:** Commit gate; commit `feat: place search through SafNet search`.

### Task 6: The Maps page (safnet `maps`)

**Files:**
- Create: `src/maps/page.rs`, `data/maps/maps.js`, `data/maps/maps.css` (served as assets)
- Modify: `src/search_page.rs` (`SearchReq.at`, Maps tab → `maps::page::html`), `src/web.rs` (`safnet://maps/view` endpoint; privacy + last view passed to the page), `src/maps/mod.rs`

**Interfaces:**
- Consumes: Tasks 1–5.
- Produces:
  - `pub struct MapView { pub lon: f64, pub lat: f64, pub zoom: f64 }` with `pub fn MapView::parse(&str) -> Option<MapView>` (`"lon,lat,zoom"`, lon ∈ [−180, 180], lat ∈ [−85.06, 85.06], zoom ∈ [0, 22]) and `Display` (6 decimals for lon/lat, 2 for zoom).
  - `SearchReq` gains `pub at: Option<MapView>`; `parse_uri` reads `at=`; `pub fn search_page::uri_at(q: &str, at: MapView) -> String` = `safnet://search?q=<q>&tab=maps&at=<view>`; `uri()` unchanged.
  - `pub fn maps::page::html(req: &SearchReq, places: Option<&anyhow::Result<Vec<Place>>>, private: bool, last: Option<MapView>) -> String`
  - `pub fn maps::page::script_json(v: &serde_json::Value) -> String` (escapes `<`, `>`, `&`, U+2028, U+2029 as `\uXXXX`)
  - `MapsReq::View(MapView)` for `safnet://maps/view?at=…` → stores pref `maps_view` (normal sessions only; reply 204). Page JS API used by Task 8: `window.safnetMaps.show(lon, lat, id)`.

- [ ] **Step 1: Failing tests:** `maps_tab_has_map_and_list` (Maps page holds `<div id="map">`, `<ol id="places">` with one row per place showing name + address, `<script src="safnet://maps/maplibre-gl.js">`, `<script src="safnet://maps/maps.js">`, CSP meta = `maps::CSP`), `other_tabs_keep_their_csp` (Pages page CSP unchanged, no `<script`), `places_json_cannot_close_script` (place named `</script><script>alert(1)</script>` → output has no `</script><script>alert`; the JSON block parses back to the same name), `start_view` (the `safnet-view` JSON block is: `at` if given; else `fit` = bounds of all places when there are places; else `last`; else `{"lon":0,"lat":20,"zoom":1.5}`), `map_view_parse` (ranges above; `NaN`, `1,2`, `1,2,3,4` → None), `uri_at_round_trips`, `nothing_found_and_error_notes` (copy from Global Constraints), `private_page_saves_nothing` (private page: `data-private="1"` on `<body>`, and Task 12 will hide the save button through it), `maps_js_never_uses_inner_html` (`include_str!("../../data/maps/maps.js")` contains no `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `eval(`), `view_endpoint_parses` (`safnet://maps/view?at=-2.59,51.45,13` → `MapsReq::View`). Run → FAIL.
- [ ] **Step 2: Implement `page.rs`** (layout: search form with placeholder `Search places` and hidden `tab=maps`, tab row as today, map filling the rest, list in a glass column on the left 280 px; list rows are `<button data-id>`; works as a plain list without JS).
- [ ] **Step 3: Implement `maps.js`** (no inline script; reads the two JSON blocks): map with `style: "safnet://maps/style.json"`; on `styleimagemissing` for `safnet-dots` add a 6×6 canvas image (dot r 0.8 `#bbbbbb` on `#fafaf8`); one HTML `Marker` per place drawn per Global Constraints (`.drop` / `.drop.selected` in `maps.css`); clicking a marker or list row selects it: marks it selected, plays the ripple at the marker's screen point (an absolutely placed element over the map, CSS keyframes per Global Constraints), `easeTo` it if off screen. `moveend` → after 1 s quiet, `fetch("safnet://maps/view?at=…")` unless `data-private`; and `history.replaceState` to the same URL with the new `at`. `window.safnetMaps.show(lon, lat, id)` = fly there (zoom ≥ 16) and select `id` if listed.
- [ ] **Step 4: Wire** in `web.rs`: page private = `req.web_view()`'s network session `is_ephemeral()`; `last` = `MapView::parse(store.pref("maps_view"))`; `View` endpoint checked with `endpoint_allowed(…, Endpoint::View)`, writes the pref only for non-ephemeral sessions.
- [ ] **Step 5: Look at it.** `cargo build`; offscreen picture as in Task 1 Step 4 with `'safnet://search?q=cafe%20bristol&tab=maps'`; compare with mockup A (quiet near-white map, ink main roads, dotted parks, glass drops). Under a live session (or the owner via the controller): scroll/pinch zoom, pan, click a drop → ripple, list row highlights.
- [ ] **Step 6:** Commit gate; commit `feat: Maps tab: Paper map, place drops, ripple`.

### Ship stage 1 (top-level, owner OK required before any push)
- safnet: merge `maps` → main locally; owner OK → push. safyre-os `safnet-maps`: pin `packages/safnet/fetch-sources.sh` `commit=`/`sha256=` to the new safnet main and bump `safnet.spec` `Release:` (date + shortcommit); add `BSD-3-Clause AND OFL-1.1` to `License:` and `%license data/maps/LICENSE.maplibre.txt data/maps/LICENSE.noto.txt`; `safnet-search` Release bump from Task 4. `make lint test-packages`; owner OK → merge to main, push, COPR builds for `safnet-search` and `safnet`; check both succeed. Update memory + `~/TODO.md`.

## Stage 2 — Place drops as their own windows (fallback B motion)

### Task 7: Place details and the place page (safnet `maps`)

**Files:**
- Create: `src/maps/details.rs`, `src/maps/place_page.rs`, `tests/fixtures/nominatim-lookup.json` (one real café reply with `extratags`, trimmed)

**Interfaces:**
- Consumes: `net::get`, `OsmId`, `Place`, `newtab::escape`.
- Produces:
  - `pub struct Details { pub name: String, pub kind: Option<String>, pub address: Option<String>, pub hours: Option<String>, pub phone: Option<String>, pub website: Option<String> }`
  - `pub fn details::lookup_url(id: &OsmId) -> String` = `https://nominatim.openstreetmap.org/lookup?osm_ids=<id>&format=jsonv2&addressdetails=1&extratags=1`
  - `pub fn details::parse(json: &str) -> anyhow::Result<Details>`
  - `pub struct details::Spacer` (`Mutex<Option<Instant>>`), `fn wait(&self)` — successive lookups ≥ 1 s apart (Nominatim policy).
  - `pub fn place_page::html(seed: &Place, details: Option<&Details>) -> String` (title = name)

- [ ] **Step 1: Failing tests:** `parse_lookup_fixture` (name, `kind` = `type` humanised: `"fast_food"` → `"Fast food"`, address formatted as in Task 5, hours = `extratags.opening_hours` verbatim, phone = `phone` or `contact:phone`, website = `website` or `contact:website`), `website_must_be_web` (`javascript:alert(1)`, `ftp://x` → None; `example.com` → `https://example.com`), `missing_fields_left_out` (no extratags → page has no hours/phone/website rows and no `Open website`), `place_page_escapes_everything` (HTML in every field never appears raw), `place_page_actions` (links `safnet://maps/act?do=web&id=N1` (only with a website), `…do=copy…` (only with an address), `…do=show…`, texts from Global Constraints; CSP `default-src 'none'; style-src 'unsafe-inline'`; no scripts), `details_failure_still_renders_seed` (`html(&seed, None)` shows the seed name + address), `lookups_are_spaced` (two `wait()` calls ≥ 1 s apart, using an injectable clock/sleep). Run → FAIL.
- [ ] **Step 2: Implement.** Layout for a round drop: one centred column (name 17 px, kind 12 px grey, rows, pill actions), near-white `#fafaf8` background, `#111` text, sized by CSS to fit the inscribed square of the window (Task 8 sizes the view).
- [ ] **Step 3:** Commit gate; commit `feat: place details from OpenStreetMap and the place drop page`.

### Task 8: Place windows (safnet `maps`)

**Files:**
- Create: `src/place_window.rs`
- Modify: `src/app.rs` (registry, numbering, closing, last-active window, shape lines to place windows), `src/web.rs` (`safnet://place?…`, `select` and `act` endpoints; `place_view`), `src/maps/mod.rs`, `src/outline.rs`, `data/maps/maps.js` (send select)

**Interfaces:**
- Consumes: Tasks 6–7.
- Produces:
  - `pub struct Selection { pub place: Place, pub x: f64, pub y: f64 }` (x/y = CSS px of the click in the page viewport); `MapsReq::Select(Selection)` for `safnet://maps/select?id=&name=&lat=&lon=&addr=&x=&y=`; `MapsReq::Act { what: ActKind, id: OsmId }`, `pub enum ActKind { Web, Copy, Show }`; `MapsReq` for `safnet://place?id=<id>` (`pub fn place_uri(id: &OsmId) -> String`).
  - `pub type PlaceKey = (bool /*private*/, OsmId)`; `pub fn place_key(private: bool, id: &OsmId) -> PlaceKey`.
  - `pub struct Places` (in `place_window.rs`, held by `App`): `fn open_or_existing(&mut self, key: PlaceKey, number: usize) -> Opened` (`pub enum Opened { New, Existing(usize) }`), `fn close(&mut self, key: &PlaceKey)`, `fn seed(&self, id: &OsmId) -> Option<Place>`, `fn set_seed(&mut self, p: Place)`, `fn details(&self, id: &OsmId) -> Option<Details>`, `fn set_details(&mut self, id: OsmId, d: Details)`; shared with the scheme handler as `Rc<RefCell<Places>>` (main thread only).
  - `pub struct PlaceWindow { pub window: gtk::Window, pub number: usize, pub key: PlaceKey, pub opener: usize /*browser window number*/, view: WebView }` with `fn new(app: &Rc<App>, number: usize, key: PlaceKey, opener: usize) -> Rc<Self>` and `fn set_outline(&self, o: Outline)`.
  - `App::select_place(&self, from_view: &WebView, sel: Selection) -> Option<usize /*opener number*/>` (Task 10 hooks `rise` in here), `App::place_act(&self, from_view: &WebView, what: ActKind, id: OsmId)`, `App::web_target(&self, opener: usize, private: bool) -> Option<Rc<BrowserWindow>>`.
  - `pub fn outline::inscribed_square_half(o: &Outline) -> f64` = `min(a, b) · 2^(−1/n)`.
  - `pub fn web::place_navigation_allowed(uri: &str) -> bool` (only `safnet://place?` and `safnet://maps/act?`).

- [ ] **Step 1: Failing tests:** `select_parses_and_validates` (good line → Selection; bad id, non-finite lat/lon/x/y, missing name → None; name/address capped at 200 chars), `place_key_separates_private` (`place_key(true, N1) != place_key(false, N1)`), `select_same_place_presents_existing` (pure registry `Places::open_or_existing(key) -> Opened::New | Opened::Existing(number)`, second call Existing), `website_tab_goes_to_opener_or_same_kind` (pure `pick_web_target(opener: Option<(usize, bool)>, recent: &[(usize, bool)], private: bool) -> Option<usize>`: opener if open; else most recent window of the same privacy; else None → a new window of that kind), `inscribed_square_half` (a = b = 100, n = 2 → 70.71 ± 0.01; n = 4 → 84.09), `place_navigation_allowed` (`https://a.com`, `safnet://newtab` → false), `place_windows_close_with_last_browser_window` (pure `closes_places(browser_windows_left: usize) -> bool`: 0 → true, 1 → false). Run → FAIL.
- [ ] **Step 2: Implement.**
  - `maps.js`: on select, `fetch("safnet://maps/select?…")` with the marker centre's `getBoundingClientRect()` centre as x/y, right after starting the ripple.
  - Handler: Select checked with `endpoint_allowed(Select)`, reply 204, then `App::select_place`. Act: checked `endpoint_allowed(Act)`, reply 204 (WebKit stays on the page), then `App::place_act`.
  - `select_place`: key from the view's privacy; existing → `present()`; else `set_seed`, takes `next_number`, opens `PlaceWindow` (undecorated, 360×360 logical px, background `#fafaf8`, title = place name, its view = `place_view` in the opener's session loading `place_uri`), records `opener` = number of the browser window that holds `from_view`.
  - `safnet://place?id=` handler: renders `place_page::html(seed, cached)`; when not cached, looks up on a worker thread (`Spacer::wait`, `net::get` 300 KiB 10 s) and caches; failure → `html(seed, None)`.
  - `place_act`: Web → `web_target` + `open_tab(website, true, None)` + `present()`; Copy → `gdk::Display::default().clipboard().set_text(address)` (from Rust's cache, never from the page); Show → if the target window has a tab showing a Maps page, switch to it and `evaluate_javascript("window.safnetMaps && safnetMaps.show(<lon>,<lat>,'<id>')")`, else open `uri_at(name, MapView{lon, lat, zoom: 16})` in a new tab; then `present()`.
  - Escape in a place window closes it. Closing removes it from the registry. `window_closed`: when no browser windows are left, close every place window.
  - The shape callback in `App::start` also routes numbers to place windows (`set_outline` sets the view's size to the inscribed square, centred).
  - Wiring check: run under meniscus and select a result: the place drop must appear beside SafNet **wired** to it and arrive by Travel (meniscus log `wired`). If GTK's `present()` doesn't hand meniscus an activation token, get one from the browser window with `gdk::Display::app_launch_context().startup_notify_id(…)` and `window.set_startup_id(&token)` before `present()`.
- [ ] **Step 3: Look at it.** Owner-style check (live session or owner via the controller): search, select three results → three drops wired to SafNet; reselect one → it comes forward, no fourth; Open website opens a tab in SafNet; Copy address pastes; Show on map pans; close SafNet → all place drops go.
- [ ] **Step 4:** Commit gate; commit `feat: each selected place opens its own drop`.

### Ship stage 2 (top-level, owner OK required)
- safnet `maps` → main, push; safyre-os `safnet-maps`: pin safnet (commit + sha256 + Release); `make lint test-packages`; push; COPR build `safnet`; check success. Owner Mac test of Task 8 Step 3.

## Stage 3 — meniscus `rise`

### Task 9: Rise motion (meniscus `maps`)

**Files:**
- Modify: `src/shell/motion_socket.rs` (read `rise`), `src/model/motion.rs` (`MotionKind::Rise`), `src/shell/motion.rs` (`start_travel`/new-window path), `src/shell/mod.rs` (pending rises on `MeniscusState`), `src/backend/offscreen.rs` (scene `rise`), `src/backend/none.rs` (snapshot already lists motions; nothing else expected)
- Test: unit tests in those modules; `tests/motion.rs`

**Interfaces:**
- Produces:
  - Line app → meniscus: `rise <n> <x> <y>` — n = the app's window number as in its `shape` lines, x/y = point in that window's surface px (decimals allowed). Only honoured from a connection that sent `shape`.
  - `pub fn parse_rise(line: &[u8]) -> Option<(usize, f64, f64)>` (finite, ≥ 0, exactly three fields)
  - `pub fn model::surface_to_page(drop: &Drop, app: Size, x: f64, y: f64) -> Point` = `drop.centre − drop.content/2 + (x / app.w · content.w, y / app.h · content.h)`
  - `MotionKind::Rise { from: Point }`; `pub const RISE: f64 = 520.0; pub const RISE_FOCUS: f64 = 160.0; pub const RISE_WAIT: u64 = 2_000;`
  - `MeniscusState.pending_rises: Vec<PendingRise { pid: u32, from: Point, at: u64 /*motion clock ms*/ }>`

- [ ] **Step 1: Failing unit tests:** `parses_rise_lines` (`rise 3 120.5 40` → (3, 120.5, 40.0); `rise 3 1 2 4`, `rise x 1 2`, `rise 3 -1 2`, `rise 3 NaN 2`, `rise 3 1` → None), `rise_needs_shape_first` (subscriber `read` with only `rise …` keeps nothing), `surface_point_maps_into_the_drop` (drop centre (900, 500), content 600×400, app 1200×800: (0, 0) → (600, 300); (1200, 800) → (1200, 700)), motion: `rise_grows_from_the_point` (look at 0 ms is a bead at `from`; at `RISE` the drop is at rest; app visible only in the last `RISE_FOCUS`), `rise_draws_its_wire_as_it_goes` (`wire_reach` rises 0 → 1 over `RISE`), add `Rise` to `a_round_drop_stays_round_through_every_motion`. Run `cargo test -q --lib` → FAIL.
- [ ] **Step 2: Failing headless tests** in `tests/motion.rs` (clock set by hand; the test process is the app, so pid matches): `a_window_after_rise_rises_from_the_point` (A mapped; connect the motion socket (helper as in `tests/gadgets.rs`), send `shape\n`, wait for a `shape 0 …` line, send `rise 0 100 50\n`; open B with an activation token from A (as `a_window_opened_by_another_travels_from_it`) → `kind_of(B) == Some(Rise { from: surface_to_page(A's drop, app size, 100, 50) })` and B is wired to A), `an_expired_rise_is_a_travel` (clock + `RISE_WAIT` + 1 before B maps → Travel), `a_rise_read_just_after_the_window_showed_still_counts` (B maps first, rise read ≤ `BECOMES_TRAVEL` ms later → B's motion becomes Rise), `a_rise_is_used_once` (C after B → Travel), `with_motion_off_a_rise_just_appears` (`SetMotion(false)` → no motion, still placed beside A). Run `cargo test -q --test motion` → FAIL.
- [ ] **Step 3: Implement.** `Subscriber::read` collects complete lines; `rise` lines from a subscriber with `wants_shape` resolve `n` through `numbers` to a WindowId, then `surface_to_page` with `drawn_drop` and `app_size` → push `PendingRise` (an unknown number is ignored). A new window of that pid claims the newest unexpired pending rise (`now − at ≤ RISE_WAIT`) where `start_travel` / the Fall start would run, and gets `Rise { from }` instead (placement beside the opener unchanged). After reading lines in `feed_motion`, a pending rise whose pid has a window whose motion is Fall/Travel with `elapsed < BECOMES_TRAVEL` converts that motion to Rise (the socket is read on frames, so the line can arrive just after the window). `motion_enabled == false` → the rise is consumed, nothing moves. `look` for Rise: like `restore` (bead at `from` → drop, `ease_out` over `RISE`, app fades in over the last `RISE_FOCUS`); `wire_reach` = `ease_in_out(ms / RISE)`; no rings. Expired pending rises are dropped on each read.
- [ ] **Step 4:** Offscreen scene `rise` (`wires: vec![(0, 1)]`, `motion: Some((1, MotionKind::Rise { from: Point::new(700.0, 560.0) }))`); film strip `./target/release/meniscus --backend offscreen --scene rise --frames 8 --out /tmp/claude-1000/rise` and look: a bead at the point swells into the drop while the wire grows to it.
- [ ] **Step 5:** README motion-socket section: document `rise`. Commit gate; commit `feat: rise: an app's new window can grow out of a point in its opener`.

### Task 10: SafNet sends `rise` (safnet `maps`)

**Files:**
- Modify: `src/shape.rs`, `src/app.rs`

**Interfaces:**
- Consumes: Task 8 `App::select_place`; Task 9 line format.
- Produces:
  - `pub fn shape::rise_line(number: usize, x: f64, y: f64) -> Option<String>` = `format!("rise {number} {x:.1} {y:.1}\n")`; None if x/y not finite or < 0; x/y clamped to ≤ 65535.
  - `pub fn shape::rise_point(css: (f64, f64), zoom: f64, view_in_window: (f64, f64), surface_offset: (f64, f64)) -> (f64, f64)` = `css · zoom + view_in_window + surface_offset`
  - `shape::connect(on_shape) -> Rc<shape::Link>`; `Link::rise(&self, number: usize, x: f64, y: f64)` — non-blocking send on the socket; not connected, WouldBlock or error → nothing (fallback B).

- [ ] **Step 1: Failing tests:** `rise_line_format` (`rise_line(2, 512.04, 300.0) == Some("rise 2 512.0 300.0\n")`), `rise_line_fits_64_bytes` (`usize::MAX`, 1e12, 1e12 → line without `\n` ≤ 64 bytes), `rise_line_refuses_bad_points` (NaN, −1, ∞ → None), `rise_point_adds_offsets` (`rise_point((100., 50.), 1.25, (0., 40.), (0., 0.)) == (125., 102.5)`), existing `parses_shape_lines` unchanged. Run → FAIL.
- [ ] **Step 2: Implement.** In `select_place`, for a new place window only: number of the browser window holding `from_view`; `view_in_window` from `from_view.compute_point(&window, &graphene::Point::new(0., 0.))`; `surface_offset` from `window.surface_transform()`; `zoom` = `from_view.zoom_level()`; send `rise` **immediately before** `present()` of the new place window. Existing window → no rise.
- [ ] **Step 3: Look at it** under a meniscus built from Task 9 (`~/meniscus/target/release/meniscus --backend winit -- dbus-run-session -- ./target/debug/safnet 'safnet://search?q=cafe%20bristol&tab=maps'`, or the owner via the controller): selecting a result → ripple, then the drop rises out of that spot, wired to SafNet. Without meniscus (no socket) → plain window, no errors.
- [ ] **Step 4:** Commit gate; commit `feat: place drops rise out of the spot on the map`.

### Ship stage 3 (top-level, owner OK required)
- meniscus `maps` → main, push; safnet `maps` → main, push. safyre-os `safnet-maps`: pin meniscus and safnet (commit + sha256 in `fetch-sources.sh` and `Release:` in each spec); `make lint test-packages`; push; COPR builds `meniscus` then `safnet`; check success. Owner Mac test: the spec's "Owner on the Mac" list.

## Stage 4 — Save this region

### Task 11: Saved regions on disk (safnet `maps`)

**Files:**
- Create: `src/maps/regions.rs`
- Modify: `src/maps/tiles.rs` (saved tiles first)

**Interfaces:**
- Consumes: `TileReq`, `tiles::Source`, `net::get`.
- Produces:
  - `pub struct Bbox { pub west: f64, pub south: f64, pub east: f64, pub north: f64 }`
  - `pub fn regions::tiles_for(b: &Bbox, max_zoom: u8) -> impl Iterator<Item = TileReq>` (zooms 0..=max_zoom, Web Mercator, lat clamped to ±85.0511)
  - `pub const MAX_ZOOM: u8 = 14; pub const MAX_TILES: usize = 4_000; pub const EST_BYTES_PER_TILE: u64 = 50_000; pub const MAX_RATE_PER_S: u32 = 8;` (builder re-checks OpenFreeMap's published terms before committing and lowers these if the terms ask; note the date in a comment)
  - `pub struct Estimate { pub tiles: usize, pub bytes: u64 }`; `pub fn regions::estimate(b: &Bbox) -> Result<Estimate, TooBig>`
  - `pub struct Region { pub id: String, pub name: String, pub bbox: Bbox, pub tiles: usize, pub done: usize, pub bytes: u64 }`
  - `pub struct Regions` (root `<data>/maps/regions`): `fn list(&self) -> Vec<Region>`, `fn start(&self, name: &str, b: Bbox) -> Result<String /*id*/>` (download on its own thread, sequential, ≤ `MAX_RATE_PER_S`, writes `<id>/<z>/<x>/<y>.pbf` and `<id>/region.json`, saves a copy of the TileJSON), `fn remove(&self, id: &str) -> Result<()>` (stops a running download), `fn tile(&self, t: TileReq) -> Option<Vec<u8>>`.

- [ ] **Step 1: Failing tests** (tempdir root, fetch closure injected): `tiles_for_counts` (world bbox at max zoom 2 → 1 + 4 + 16 tiles), `tiles_for_small_city` (a 10 km box near 51.45° N at z14 → expected count from the Mercator formula, computed in the test), `estimate_refuses_too_big` (> `MAX_TILES` → `TooBig`), `region_downloads_and_lists` (fake fetch; `list()` shows `done == tiles`, `bytes` = sum), `saved_tile_served_without_network` (`Source` with a failing fetch still returns a saved tile through `Regions::tile`), `remove_deletes_files` (dir gone, list empty, a running download stops), `region_ids_are_safe` (`remove("../x")` Err; ids are generated, `[a-z0-9-]` only), `failed_tiles_are_skipped_not_fatal` (one fetch error → region still finishes with `done == tiles − 1`). Run → FAIL.
- [ ] **Step 2:** Implement; `Source::tile` asks `Regions::tile` first; TileJSON falls back to the region copy when offline.
- [ ] **Step 3:** Commit gate; commit `feat: saved map regions on disk`.

### Task 12: "Save this region" on the Maps page (safnet `maps`)

**Files:**
- Modify: `src/maps/mod.rs`, `src/web.rs`, `src/maps/page.rs`, `data/maps/maps.js`, `data/maps/maps.css`

**Interfaces:**
- Consumes: Task 11.
- Produces: endpoints (all `Endpoint::Region`, refused for private views) `safnet://maps/region/estimate?bbox=w,s,e,n` → `{"tiles":T,"bytes":B}` or `{"too_big":true}`; `…/region/save?bbox=…&name=…` → `{"id":…}`; `…/region/list` → `{"regions":[{id,name,tiles,done,bytes}]}`; `…/region/remove?id=…` → 204.

- [ ] **Step 1: Failing tests:** `region_endpoints_parse` (bbox with west > east, non-finite, out of range → None; name capped 80 chars), `private_view_cannot_save` (Region endpoints refused for ephemeral sessions — pure `region_allowed(private: bool) -> bool`), `page_has_save_button_unless_private` (`Save this region` present on normal Maps page, absent with `private = true`), `estimate_copy` (pure `estimate_text(Estimate{tiles: 240, bytes: 12_000_000}) == "Save about 12 MB (240 map pieces)?"`; `< 1 MB` → `"Save about 1 MB …"`). Run → FAIL.
- [ ] **Step 2: Implement.** Button in a glass pill top-right of the map; click → estimate for `map.getBounds()` → confirm line with `Save` / `Cancel` (or `Zoom in to save a smaller area.`); Save → name = the query if any, else `Saved <YYYY-MM-DD>`; `Saved regions` panel lists regions with progress (`done/tiles`) polled every 1 s while any is unfinished, each with `×`; clicking a region's name fits the map to its bbox.
- [ ] **Step 3: Look at it:** save a small area, turn networking off (`nmcli networking off`, owner's OK first, or owner via the controller), reload the Maps tab: the saved area still draws; remove it with ×.
- [ ] **Step 4:** README: a short Maps section (where data comes from, saved regions location). Commit gate; commit `feat: save a map region for offline use`.

### Ship stage 4 (top-level, owner OK required)
- safnet `maps` → main, push; safyre-os `safnet-maps`: pin safnet (commit + sha256 + Release); `make lint test-packages`; merge, push; COPR build `safnet`; check success. Update memory + `~/TODO.md` (Maps done; Shopping next).
