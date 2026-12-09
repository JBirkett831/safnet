# Site Blocking Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The owner can block sites in SafNet so no link, redirect, popup, new tab or hidden frame to them goes through; a drop-styled page says it was stopped and can unblock.

**Architecture:** Pure pieces (store column, rule building, input → site, blocked-target decision, blocked page HTML) with unit tests; then glue: rules appended last to the WebKit filter, `decide-policy` + main-frame load failures route to `safnet://blocked?site=…`, Blocked-panel buttons and a "Blocked sites…" list.

**Tech Stack:** existing SafNet stack (Rust, gtk4 0.11, webkit6 0.6, rusqlite, serde_json).

**Spec:** `docs/superpowers/specs/2026-12-08-site-blocking-design.md` (approved). Parent spec: `~/safyre-os/docs/superpowers/specs/2026-12-08-safyre-browser-design.md`.

## Global Constraints

- A blocked "site" = registrable domain (`site::site_of`), covering all its subdomains.
- Block rules come **after** all list rules, list exceptions and `PING_RULE`; total rules ≤ `WEBKIT_MAX_RULES` (the list cap shrinks by the number of block rules).
- "Allow this site" never overrides a user block. Forget everything keeps the block list. Private windows use the main store's list.
- Blocked page: no external resources, never in history, Unblock reachable only from SafNet's own page.
- Commit gate: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. A redirect chain or script redirect ending on a blocked site (server 302, `location=`, meta refresh) shows the blocked page, not a WebKit error page → Task 2 runtime check with a local server.
2. Typed input like `https://www.Example.com/path`, `example.com`, ` m.example.co.uk ` blocks the right site; garbage (`""`, `"hello world"`) is refused → Task 1 tests.
3. A blocked site embedded as an iframe/image on an allowed page doesn't load and doesn't replace the page → Task 2 runtime check.
4. Unblocking from the blocked page goes back to where the user was heading, and a web page can't trigger unblock by linking to `safnet://` → Task 1 test (pure decision) + Task 2 check.
5. Many blocked sites (e.g. 500) still compile under the rule cap → Task 1 test.

---

### Task 1: Pure pieces

**Files:** Modify `src/store.rs`, `src/blocking.rs`, `src/site.rs`, `src/newtab.rs` (or create `src/blockedpage.rs` if newtab.rs would mix concerns — builder's call); tests in each.

**Interfaces — Produces:**
- `Store::block(&self, site: &str, blocked: bool) -> anyhow::Result<()>`, `Store::blocked(&self) -> HashSet<String>`; schema migration adds `sites.blocked INTEGER NOT NULL DEFAULT 0` to existing databases (`ALTER TABLE` if the column is missing). `forget_everything` keeps rows with `blocked = 1` (clears their kept/allowed flags).
- `site::site_of_input(text: &str) -> Option<String>`: trims; accepts a bare host or a URL; returns `site_of(host)` lowercased; None for empty, spaces inside, or no dot (except `localhost`).
- `blocking::site_block_rule(site: &str) -> serde_json::Value`: `{"trigger":{"url-filter":"^[a-z][a-z0-9+.-]*://([^/:@]*\\.)?<escaped site>([:/?#]|$)"},"action":{"type":"block"}}` (regex-escape the site).
- `blocking::webkit_filter_with(lists: &[&str], blocked: &[String]) -> anyhow::Result<String>`: lists capped at `WEBKIT_MAX_RULES - 1 - blocked.len()`, then `PING_RULE`, then one block rule per site (sorted, deduped). `webkit_filter(lists)` = `webkit_filter_with(lists, &[])`.
- `blocking::blocked_target(uri: &str, blocked: &HashSet<String>) -> Option<String>`: the blocked site if `uri` is http(s)/ws(s) and its host's site is in the set.
- `blocked_page::html(site: &str) -> String` (escaped; "SafNet stopped <site>", "You blocked this site.", an Unblock button linking to `safnet://unblock?site=<url-encoded site>`; inline CSS reusing newtab.css tokens; CSP `default-src 'none'; style-src 'unsafe-inline'`).
- `blocked_page::unblock_target(uri: &str, from: Option<&str>) -> Option<String>`: Some(site) only when `uri` is `safnet://unblock?site=…` AND `from` (the page the click came from) starts with `safnet://blocked`.

- [ ] **Step 1: Failing tests:** `store::block_and_unblock` (block "example.com" → in `blocked()`; unblock → gone; keep/allow flags untouched); `store::forget_everything_keeps_blocks`; `store::old_database_gets_blocked_column` (create the old schema by hand, open, block works); `site::input_to_site` (`"https://www.Example.com/path"`→`example.com`, `" m.example.co.uk "`→`example.co.uk`, `"example.com"`→`example.com`, `""`/`"hello world"`/`"foo"`→None, `"localhost"`→`localhost`); `blocking::block_rule_matches_site_and_subdomains` (compile the regex with the `regex` dev-dependency: matches `https://example.com/`, `http://cdn.example.com:8080/x`, `wss://a.b.example.com`; not `https://notexample.com/`, `https://example.com.evil.net/`, `https://evil.net/?u=example.com`); `blocking::block_rules_come_last` (`webkit_filter_with(&[small list], &["b.com","a.com","a.com"])` → last two rules are a.com, b.com blocks; PING_RULE before them); `blocking::many_blocks_fit_the_cap` (500 sites + a list exceeding the cap → total == WEBKIT_MAX_RULES with all 500 present via a small-cap helper or the real cap); `blocking::blocked_target_decides` (`https://x.example.com/a` with {example.com} → Some("example.com"); `about:blank`, `safnet://newtab`, `https://ok.org` → None); `blocked_page::escapes_and_links` (site `<b>` escaped; contains `safnet://unblock?site=`); `blocked_page::only_the_blocked_page_unblocks` (from `Some("safnet://blocked?site=x.com")` → Some("x.com"); from `Some("https://evil.net/")` or None → None).
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit gate; `git commit -m "feat: block list pieces (store, rules, blocked page)"`.

### Task 2: Wiring and UI

**Files:** Modify `src/app.rs` (filter build uses `webkit_filter_with` with `store.blocked()`; hash includes the block list; rebuild on change), `src/web.rs` (`decide_policy` gets access to the blocked set — e.g. pass an `Rc<dyn Fn(&str) -> Option<String>>` or the App weak ref; register `safnet://blocked` and handle `safnet://unblock`), `src/window.rs` (main-frame `load-failed` whose failing URI has a blocked site → show the blocked page; history never records `safnet://blocked`), `src/panels.rs` + `src/chrome/mod.rs` (Blocked panel: "Block this site" / "Unblock this site", "Blocked sites…" sub-panel listing sites with × and a field + Block button using `site_of_input`; invalid input shows the existing error style).

**Interfaces — Consumes:** Task 1's functions.

- [ ] **Step 1:** Navigation/new-window actions to a blocked site → `decision.ignore()` and load `safnet://blocked?site=<site>` in that view; for a new-window action, ignore it and open nothing (the opener page stays). Main-frame `load-failed` with a blocked target (content filter stopped a redirect) → load the blocked page in that view. Unblock link: `decide-policy` sees `safnet://unblock…` from the blocked page → `store.block(site,false)`, rebuild filter, then go back (or newtab if no history).
- [ ] **Step 2:** Panel buttons + list; Block takes effect immediately for navigation (in-memory set via store) and in the filter after recompile; open tabs already showing a newly blocked site are left as they are (next navigation is stopped) — builder may reload them to the blocked page if simple.
- [ ] **Step 3:** Runtime checks offscreen (same harness as earlier tasks; debug build; throwaway HOME): a local http server with pages that (a) 302 to a blocked host, (b) `setTimeout(location=…)` to it, (c) embed it in an iframe and img, (d) `window.open` to it on load. Pages are served from `localhost` (allowed) and point at `127.0.0.1` (blocked: sites are by host, so these are different sites); never edit /etc/hosts. Screenshot the blocked page; log that the iframe/img never hit the server.
- [ ] **Step 4:** Commit gate; `git commit -m "feat: block sites — links, redirects and frames to them never load"`.
