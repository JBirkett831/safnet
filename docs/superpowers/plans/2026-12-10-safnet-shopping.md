# SafNet Shopping Tab Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Shopping tab of `safnet://search` shows a grid of products (picture, name, price, store), filled in card by card from the top store pages, same items grouped cheapest-first.

**Architecture:** A new `src/shop/` module: a page fetcher (the thumbnail fetcher's rules, HTML instead of images, SafNet's browsing User-Agent), a product reader (schema.org JSON-LD, then Open Graph), and candidate picking + grouping keys. `web.rs` serves two guarded JSON endpoints (`safnet://shop/list`, `safnet://shop/item`) and two bundled files; the Shopping page draws placeholder cards and `shop.js` fills them. A probe example runs the real reader over 5 live searches before any UI is built (owner gate).

**Tech Stack:** Rust (gtk4 0.11, webkit6 0.6, ureq 3, serde_json), plain JS for the page. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-10-safnet-shopping-design.md` (owner-approved 2026-12-10). Read it with this plan.

## Global Constraints

- Work on branch `shopping` in a worktree at `~/safnet-shopping` (from safnet `main`). Nothing is pushed and no COPR build happens without the owner's OK.
- **Every dev run of safnet** (headless or not) sets `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` and `XDG_STATE_HOME` to a fresh scratch dir, so the owner's real profile is never touched (Maps ruling R7).
- Fetches send no cookies and no Referer, follow at most 3 redirects, and check every hop against the block list. The User-Agent is the WebView's own (`webkit6::Settings::user_agent()`), never hard-coded and never another browser's.
- Page fetch: `text/html` or `application/xhtml+xml` only, at most 1.5 MiB (`1_572_864` bytes), 6 s overall.
- Prices come only from schema.org Product data or Open Graph `product:price:amount` / `og:price:amount`. No text scraping.
- `safnet:` pages: no inline script, `script-src safnet:`, `connect-src safnet:`, images only via `safnet://thumb?url=…`.
- The debug log (`crate::app::debugging()`) prints hosts only, never full product URLs.
- Exact copy:
  - gap line: `Prices come from the stores SafNet could reach, and may have changed.`
  - none found: `SafNet couldn't find prices for this. Try different words, or search Pages.` ("search Pages" links to the Pages tab for the same query)
  - stock: `Out of stock`
  - group: `from N stores` (N ≥ 2)
- `cargo test` and `cargo clippy --all-targets -- -D warnings` stay clean.
- Disk is tight (about 11 GB free): don't keep a second `target/` around. The worktree reuses the main checkout's target dir via `CARGO_TARGET_DIR=~/safnet/target`.

## Review Focus

1. **Product data in odd shapes**: `@graph`, top-level arrays, `@type` as an array, `ProductGroup` with `hasVariant`, `offers` as an array, `AggregateOffer`, `image` as a string, array or `ImageObject`. Expect it to read these (owner: Task 2 fixtures).
2. **Ambiguous prices** like `"1.299,00"`, `"From $10"`, `"0"` or negative numbers. Expect no card rather than a wrong price (Task 2 `price_rejects_ambiguous`).
3. **A store redirecting to a blocked site, or to `file:`/`http://localhost`.** Expect the fetch to be refused (Task 1 `page_refuses_redirect_to_blocked`; `check_url` already rejects non-web).
4. **A web page calling `safnet://shop/item` itself.** Display isolation already blocks it; the guard must also refuse any view not showing a Shopping results page (Task 4 `shop_endpoint_allowed_only_from_shopping_page`).
5. **Mixed currencies in one search** (USD with GBP). Never compare them: group keys stay apart across currencies, and the most common currency sorts first (Task 3 `group_key_includes_currency`; shop.js sort in Task 5).

---

### Task 1: Page fetcher

**Files:**
- Modify: `src/thumb.rs`: pull the redirect/deadline loop out of `fetch` into a shared core; `fetch` keeps its behaviour and tests.
- Create: `src/shop/mod.rs` (module root, declares `pub mod fetch; pub mod product;`), `src/shop/fetch.rs`
- Modify: `src/lib.rs` (`pub mod shop;`)

**Interfaces:**
- Produces:
  - `thumb::get(url: &str, ua: &str, deadline: Duration, max_bytes: u64, accept: impl Fn(&str, Option<u64>) -> bool, allowed: impl Fn(&str) -> bool) -> anyhow::Result<Fetched>`
  - `pub struct Fetched { pub bytes: Vec<u8>, pub content_type: String, pub final_url: String }`
  - `thumb::fetch` becomes `get(url, "SafNet", 8 s, MAX_BYTES, accept, allowed)`, with the same return type as today.
  - `shop::fetch::page(url: &str, ua: &str, allowed: impl Fn(&str) -> bool) -> anyhow::Result<(String /*html, lossy UTF-8*/, String /*final url*/)>`
  - `shop::fetch::MAX_PAGE: u64 = 1_572_864`, `shop::fetch::DEADLINE = Duration::from_secs(6)`

- [ ] **Step 1: Write the failing tests** in `src/shop/fetch.rs`, using thumb.rs's local `serve`/`reply` test helpers (make them `pub(crate)` under `#[cfg(test)]`):
  - `page_sends_given_ua_and_no_cookie_or_referer`: the request contains `user-agent: test-ua/1.0\r\n` and no `cookie:` or `referer:` line.
  - `page_accepts_html_with_charset`: `text/html; charset=utf-8` gives the body text.
  - `page_rejects_image`: `image/png` gives an error.
  - `page_rejects_oversize`: `content-length: 1572865` gives an error.
  - `page_returns_final_url_after_redirect`: a 301 to `/p2` makes `final_url` end in `/p2`.
  - `page_refuses_redirect_to_blocked`: when `allowed` rejects the redirect target, it errors and the second request is never made.
- [ ] **Step 2: Run them and make sure they fail.** Run `cargo test shop::fetch`. Expected: compile errors or failures.
- [ ] **Step 3: Implement `thumb::get` and `shop::fetch::page`.** Refactor `thumb::fetch` onto `get`. All existing thumb tests must still pass unchanged.
- [ ] **Step 4: Run the tests.** Run `cargo test thumb shop::fetch`. Expected: all pass.
- [ ] **Step 5: Commit** with message `shop: page fetcher on the thumbnail fetcher's rules`.

### Task 2: Product reader

**Files:**
- Create: `src/shop/product.rs`
- Create fixtures: `tests/fixtures/shop/{jsonld-product.html, jsonld-graph.html, jsonld-aggregate.html, jsonld-productgroup.html, og-only.html, no-price.html, bad-json.html, out-of-stock.html}`. These are small hand-written pages shaped like real stores' markup.

**Interfaces:**
- Produces:
  ```rust
  pub struct Product {
      pub name: String,
      pub image: Option<String>,   // absolute http(s) URL
      pub price: f64,              // > 0
      pub currency: String,        // upper-case ISO code; "" if the page gave none
      pub in_stock: bool,
      pub store: String,
      pub url: String,             // the page's final URL
      pub gtin: Option<String>,    // digits only, leading zeros stripped
      pub mpn: Option<String>,
      pub brand: Option<String>,
  }
  pub fn read(html: &str, page_url: &str) -> Option<Product>
  pub fn parse_price(v: &serde_json::Value) -> Option<f64>
  ```

- [ ] **Step 1: Write the failing tests:**
  - `reads_jsonld_product`: name, image, `price == 129.99`, `currency == "USD"`, `in_stock`, store from `offers.seller.name`.
  - `reads_graph_and_type_array`: the Product sits inside `@graph`, with `"@type": ["Product","Thing"]`.
  - `reads_aggregate_offer_low_price`: `lowPrice` `"19.50"` gives `19.5`.
  - `offers_array_takes_cheapest_in_stock`: offers of 30 (in stock), 20 (`OutOfStock`) and 25 (in stock) give `25` with `in_stock`.
  - `all_out_of_stock_gives_cheapest_marked_out`: `in_stock == false`.
  - `reads_productgroup_first_priced_variant`
  - `image_forms`: a string, an array (first item), an `ImageObject{url}`, and a relative `/img/a.jpg` resolved against the page give absolute URLs. A `data:` image gives `None`.
  - `og_fallback`: `og:price:amount` 49 + `og:price:currency` EUR + `og:image` + `og:title`, with store from `og:site_name`.
  - `store_falls_back_to_host`: no seller or site name gives `example-shop.com` (without `www.`).
  - `no_price_is_none`, `bad_json_block_skipped_others_used`
  - `price_rejects_ambiguous`: `parse_price` accepts `12`, `"12.5"` and `"1,299.00"` (giving `1299.0`). It rejects `"1.299,00"`, `"From $10"`, `"0"`, `"-5"`, `""` and `null`.
  - `gtin_normalised`: `"gtin13": "0194253397601"` gives `"194253397601"`, and an 8–14 digit check rejects other lengths.
- [ ] **Step 2: Run them and make sure they fail.** Run `cargo test shop::product`.
- [ ] **Step 3: Implement it.**
  - Find `<script type="application/ld+json">` blocks with a case-insensitive scan: the attribute may use either quote or none, and other attributes may sit around it. Find `<meta property|name="…" content="…">` the same way. No HTML parser crate.
  - Decode the `&amp; &quot; &#39; &lt; &gt;` entities in meta content and in names.
  - Availability: anything containing `OutOfStock`, `SoldOut` or `Discontinued` is out of stock; anything else, or a missing value, is in stock.
  - Price regex-free rule: either digits with an optional `.` and 1–2 decimals, or `\d{1,3}(,\d{3})+` with an optional `.dd`.
- [ ] **Step 4: Run the tests.** Run `cargo test shop::product`. Expected: all pass.
- [ ] **Step 5: Commit** with message `shop: read schema.org / Open Graph product data`.

### Task 3: Picking store pages and grouping keys

**Files:**
- Modify: `src/shop/mod.rs`

**Interfaces:**
- Consumes: `search::Hit`, `blocking::blocked_target`, `site::site_of_input` (as `search_page::results` uses them).
- Produces:
  - `pub fn candidates(hits: &[Hit], blocked: &HashSet<String>, n: usize) -> Vec<String>`: http(s) only, not blocked, not on `SKIP`, one URL per page with duplicates removed, in search order, at most `n`.
  - `pub const PER_PAGE: usize = 10;`
  - `pub const SKIP: &[&str]` holds the starting list: wikipedia.org, wikimedia.org, youtube.com, reddit.com, quora.com, x.com, twitter.com, facebook.com, instagram.com, tiktok.com, pinterest.com, medium.com, github.com, nytimes.com, cnn.com, bbc.com, bbc.co.uk, theverge.com, cnet.com, techradar.com, tomsguide.com, rtings.com, wired.com, engadget.com. A site matches when its host equals the entry or ends with `.entry`.
  - `pub fn group_key(p: &product::Product) -> String`:
    - `"g:{gtin}|{currency}"` if there's a GTIN
    - else `"m:{brand}|{mpn}|{currency}"` (lower-case) if there are both a brand and an MPN
    - else `"n:{words}|{currency}"`, where `words` is the name lower-cased, split on non-alphanumerics, with the stop words `the a an new for with and of in by` dropped, sorted, de-duplicated and joined with a space
  - `pub fn item_json(p: &product::Product) -> serde_json::Value`: `{"name","image": thumb URI or null, "price", "currency", "shown", "store", "url", "stock": bool, "group"}`.
    - `shown` is `$12.99` / `€12.99` / `£12.99` / `¥1299` for USD/EUR/GBP/JPY, else `12.99 CHF`, else the bare number when there's no currency.
    - `image` is `search_page::thumb_uri(url)`.

- [ ] **Step 1: Write the failing tests:**
  - `candidates_skip_blocked_nonstores_and_dupes`: the hits are wikipedia, a blocked shop, `https://shop.example/a`, `https://shop.example/a` again, `ftp://x` and 11 more shops; the result is 10 URLs, with `shop.example/a` first and once only.
  - `skip_matches_subdomains`: `en.wikipedia.org` is skipped, but `notwikipedia.org` is not.
  - `group_key_prefers_gtin_then_mpn_then_name`
  - `group_key_name_is_order_free`: "Apple AirPods Pro (2nd generation)" and "AirPods Pro 2nd Generation - Apple" give the same key. "AirPods Pro" and "AirPods Max" don't.
  - `group_key_includes_currency`: the same GTIN in USD and GBP gives different keys.
  - `item_json_shapes_price_and_thumb`: 1299.0 USD gives `shown == "$1299.00"` (two decimals, no thousands separator), 1299.0 JPY gives `"¥1299"`, 5.0 CHF gives `"5.00 CHF"`, and the image starts with `safnet://thumb?url=`.
- [ ] **Step 2: Run them and make sure they fail.** Run `cargo test shop::tests`.
- [ ] **Step 3: Implement `candidates`, `group_key` and `item_json`.**
- [ ] **Step 4: Run the tests.** Run `cargo test shop`. Expected: all pass.
- [ ] **Step 5: Commit** with message `shop: pick store pages, grouping keys, card JSON`.

### Task 3b: Live probe — OWNER GATE

**Files:**
- Create: `examples/shop_probe.rs`, which stays in the repo as the tool for the "is shopping still working" check.

**Interfaces:**
- Consumes: `search::query_starting(&socket_path(), q, Tab::Pages, 1, start_service)`, `shop::candidates`, `shop::fetch::page`, `shop::product::read`.
- Behaviour: `cargo run --example shop_probe -- [--ua <string>] <query>...`. With no `--ua`, it uses `webkit6::Settings::new().user_agent()`; call `gtk::init()` first if that needs it. For each query it prints, per candidate: the host, then either `price shown store` or the reason it got none (`refused 403`, `no product data`, `timeout`, …). It ends with `N/10 priced, stores: a, b, c`. Hosts only, no full URLs.

- [ ] **Step 1: Write the example** (no unit tests; it's a tool).
- [ ] **Step 2: Run it.**
  ```
  XDG_DATA_HOME=$S/d XDG_CONFIG_HOME=$S/c XDG_CACHE_HOME=$S/k XDG_STATE_HOME=$S/s \
    cargo run --example shop_probe -- airpods "usb c cable" "running shoes" "coffee grinder" lego
  ```
  Here `$S` is a fresh scratch dir. The search service socket is the user's own (`$XDG_RUNTIME_DIR` is unchanged).
- [ ] **Step 3: Check eBay.**
  - Copy `/usr/share/safnet-search/settings.yml` to scratch and add `- name: ebay` with `disabled: false`, `inactive: false`.
  - Start a second service on a scratch socket. Use a scratch copy of `/usr/libexec/safnet-search/run` with `SEARXNG_SETTINGS_PATH` pointed at the copy, plus `SAFNET_SEARCH_SOCKET=$S/ebay.sock`.
  - Ask it `GET /search?q=airpods&format=json&engines=ebay` and record whether results carry a `price` and a `thumbnail`.
  - Stop it afterwards.
  - Don't use any other fetching tool or browser impersonation.
- [ ] **Step 4: Commit** with message `shop: live probe example`.
- [ ] **Step 5: STOP and report to the owner:**
  - the per-search lines from Step 2
  - the eBay result
  - a yes/no against the spec's bar: "most searches give prices from 3+ stores"

  Don't start Task 4 until the owner says go. If the bar isn't met, that's a new conversation (spec, Build order).

### Task 4: Endpoints in web.rs

**Files:**
- Modify: `src/shop/mod.rs`: add request parsing, the asset table and the guard.
- Modify: `src/web.rs`: routing in `register_pages`, plus `serve_shop_list` and `serve_shop_item`.
- Create: empty `data/shop/shop.js` and `data/shop/shop.css` stubs, filled in by Task 5.

**Interfaces:**
- Consumes: Tasks 1–3. `finish_map_response`-style replies, renamed or shared as `finish_json(req, status, body)` with `Access-Control-Allow-Origin: safnet://search`.
- Produces:
  - `pub enum ShopReq { Asset(&'static str), List { q: String, page: u32 }, Item(String /*url*/) }`
  - `pub fn parse(uri: &str) -> Option<ShopReq>` takes `safnet://shop/shop.js`, `safnet://shop/shop.css`, `safnet://shop/list?q=…&p=N` (with p from 1 to 50) and `safnet://shop/item?u=<percent-encoded http(s) url>`.
  - `pub fn asset(name: &str) -> Option<(&'static [u8], &'static str)>`
  - `pub fn endpoint_allowed(view_uri: Option<&str>) -> bool`: true only when the view shows `safnet://search?…tab=shopping…`.
  - `list` replies with a JSON array of up to `PER_PAGE` candidate URLs for Pages page `p`. The service is down → 503.
  - `item` replies with `item_json`, or `null` with status 200 when there's no product data (the card goes away), or an error status when the fetch is refused or blocked.
  - The UA is read on the main thread from `req.web_view()` → `WebViewExt::settings` → `user_agent()`. If that's missing, the item is refused (no fallback UA).
  - An in-flight cap: a process-wide `AtomicUsize`. A 21st concurrent item gets 503, and the counter is released in a drop guard.

- [ ] **Step 1: Write the failing tests** (in `shop/mod.rs`):
  - `parses_shop_requests`: the asset, list and item forms. `p=0`, `p=51`, a missing `q`, `u=file:///etc/passwd`, `u=javascript:…` and an unknown path all give `None`.
  - `shop_endpoint_allowed_only_from_shopping_page`: the Shopping results page is allowed. The Pages tab, the Maps tab, `https://evil.example/`, `None` and `safnet://newtab` are not.
  - `assets_have_types`: `text/javascript` and `text/css`.
- [ ] **Step 2: Run them and make sure they fail.** Run `cargo test shop`.
- [ ] **Step 3: Implement the parsing and the guard, then wire up `web.rs`.** Route before `search_page::parse_uri`. Workers use `gio::spawn_blocking`, like `serve_thumb`. Re-check the block list on the item URL before fetching.
- [ ] **Step 4: Run the tests and clippy.** Run `cargo test && cargo clippy --all-targets -- -D warnings`. Expected: clean.
- [ ] **Step 5: Commit** with message `shop: guarded list/item endpoints`.

### Task 5: The Shopping page and shop.js

**Files:**
- Create: `src/shop/page.rs`
- Fill: `data/shop/shop.js`, `data/shop/shop.css`
- Modify: `src/search_page.rs`: drop "Coming soon". `Tab::Shopping` no longer reaches `html()`.
- Modify: `src/web.rs`: `serve_search` sends Shopping to `serve_shop_search`, which asks the Pages search on a worker and renders `shop::page::html`.

**Interfaces:**
- Consumes: `search_page::tabs`, `search_page::title`, `maps::page::script_json` (move it to a shared spot if needed), `shop::candidates`, `maps::CSP` (or a `shop::CSP` with the same content minus worker/child).
- Note: the page waits for the Pages search (about 1–3 s, like every other tab) and then appears with its placeholders. Card *filling* is what's progressive. This is Claude's reading of the spec's "returns at once".
- Produces: `pub fn html(req: &SearchReq, urls: Option<&anyhow::Result<Vec<String>>>) -> String`.
  - Same header, search field and tabs as the other tabs.
  - `<div class="grid shop" id="shop">` holds one `<div class="card wait">` placeholder per URL.
  - `<script type="application/json" id="safnet-shop">{"q":…,"page":N,"urls":[…]}</script>`, `<script src="safnet://shop/shop.js">` and the gap line `<p class="gap">…</p>`.
  - A "More" button (`<button id="more">More</button>`) when `urls.len() == PER_PAGE`.
  - The service is down → the same note as the other tabs. No URLs → the none-found copy.

shop.js behaviour (the implementer writes it; this pins the decisions):
- It fetches `safnet://shop/item?u=` for each URL, at most 6 at a time, so a slow store never blocks the rest.
- On `null` or an error, the placeholder is removed.
- On an item, it's put into its group by `group`. A group's card shows the cheapest in-stock member's picture, name, `shown` and store, plus `from N stores` when N ≥ 2. A `<details>` lists every member (store, shown, `Out of stock` when not in stock), each linking to its `url`.
- **Order:** groups with any in-stock member come first. Within those, the most common currency's groups come first, then by price ascending. Out-of-stock-only groups come last.
- Re-sort on each arrival without moving the card under the pointer: hold re-ordering while the pointer is over the grid, and apply it when the pointer leaves.
- All text goes in with `textContent`. URLs are only set as `href` after a `^https?://` check, and image `src` only after a `^safnet://thumb\?` check.
- "More": fetch `safnet://shop/list?q=…&p=N+1`, drop URLs already on the page, add placeholders and fetch as above. Hide the button when fewer than `PER_PAGE` come back.
- When every fetch has settled and no card has a price, show the none-found copy.
- The placeholder shimmer stops under `prefers-reduced-motion: reduce`.

shop.css: the card look follows `data/search.css`'s Images grid and the drop style in `data/newtab.css`: rounded drop cards, picture on top (object-fit contain on white), price large, store small.

- [ ] **Step 1: Write the failing tests** (in `shop/page.rs`):
  - `page_has_placeholders_and_data`: 10 URLs give 10 `card wait` divs, and the `safnet-shop` JSON round-trips the URLs.
  - `page_script_only_from_safnet`: every `<script` is either `type="application/json"` or `src="safnet://`, and the CSP meta is present.
  - `page_escapes_query`: `q = "</script><b>"` never appears raw.
  - `page_service_down_note` and `page_no_urls_none_found_copy`: the exact copy, with "search Pages" linking to `search_page::uri(q, Tab::Pages, 1)`.
  - `more_button_only_when_full`
  - `gap_line_present`: the exact copy.
- [ ] **Step 2: Run them and make sure they fail.** Run `cargo test shop::page`.
- [ ] **Step 3: Implement `html`, shop.js, shop.css and the routing.**
- [ ] **Step 4: Run the tests and clippy.** Run `cargo test && cargo clippy --all-targets -- -D warnings`. Expected: clean.
- [ ] **Step 5: Do a dev run under R7's isolated dirs.**
  - Open `safnet://search?q=coffee+grinder&tab=shopping`.
  - Check: placeholders show at once, cards fill one by one, a grouped card shows `from N stores`, the details links open the store, More adds cards, and a nonsense query shows the none-found copy.
  - Take a screenshot for the owner if the session can.
- [ ] **Step 6: Commit** with message `shop: Shopping tab page and card filling`.

### Task 6: Finish

- [ ] **Step 1:** Run `cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`. All must be clean.
- [ ] **Step 2:** Re-run `shop_probe` on the 5 searches and record the numbers in the ledger.
- [ ] **Step 3:** Update `README.md`'s search section: one paragraph on Shopping. It covers that the tab visits the top store pages when you open it, that no cookies are sent, and that stores refusing SafNet don't appear.
- [ ] **Step 4:** Commit with message `docs: Shopping in README`.
- [ ] **Step 5:** Report to the top level with the ship notes:
  - Bump `packages/safnet` in safyre-os to the new commit.
  - It needs no `safnet-search` change, unless the eBay check found eBay worth enabling. That would be a separate `settings.yml` change and needs the owner's OK.
