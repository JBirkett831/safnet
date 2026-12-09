# Microphone per site — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sites the person allows in the dot's panel can use the microphone; others are refused with a quiet mic hint on the dot.

**Architecture:** A `mic` column in the `sites` table; the dot's panel gets an Allow/Stop button and, after a refusal, a first line saying the site asked; each view handles WebKit's `permission-request`, allowing audio-only requests from allowed sites, and marks the tab when it refuses one.

**Tech Stack:** Rust, gtk4 0.11, webkit6 0.6 (`connect_permission_request`, `UserMediaPermissionRequest::is_for_audio_device/is_for_video_device`, `Settings::set_enable_media_stream`), rusqlite.

**Spec:** `docs/superpowers/specs/2026-12-09-microphone-design.md`

## Global Constraints
- Copy (exact): `"Allow microphone"`, `"Stop allowing microphone"`, `"This site asked for the microphone"`; the dot's mark text `"mic"`.
- Only audio-only user-media requests from an allowed site are allowed; every other permission request is denied.
- Private windows: read the main store's mic choices, show no mic button, save nothing.
- Forget everything clears mic choices (blocked sites still stay).
- `unsafe_code = "deny"`, no new crates.

## Review Focus
1. Allowed site asks for mic + camera together → denied (Task 3 `user_media_decision`).
2. Old database without the `mic` column → migrates, nothing lost (Task 1 `old_database_gains_mic`).
3. Forget everything → mic choices gone, blocked kept (Task 1 `forget_clears_mic`).
4. Private window → no mic button (Task 2 `private_has_no_mic_button`).
5. Mark from site A must not show after navigating to site B (Task 3 `asked_mark_follows_site`).

---

### Task 1: store

**Files:** Modify `src/store.rs` (schema, migration next to `blocked`'s, `forget_everything`, new methods, tests).

**Produces:** `Store::allow_mic(&self, site: &str, on: bool) -> anyhow::Result<()>`, `Store::mic_allowed(&self) -> HashSet<String>`.

- [ ] Tests: `mic_round_trip` (allow a.org → in set; off → not), `forget_clears_mic` (a.org mic + b.org blocked; forget → mic set empty, b.org still blocked), `old_database_gains_mic` (create the pre-mic `sites` table with kept/allowed/blocked and a row, open → `allow_mic` works, row kept).
- [ ] Run `cargo test --lib store` → FAIL; implement (`mic INTEGER NOT NULL DEFAULT 0` in SCHEMA and an `ALTER TABLE` guarded like `blocked`; forget: `DELETE FROM sites WHERE blocked = 0; UPDATE sites SET kept = 0, allowed = 0, mic = 0`); PASS; commit `feat: remember microphone choices per site`.

### Task 2: panel and dot

**Files:** Modify `src/panels.rs` (`PanelAction`, `blocked_actions`, `blocked`), `src/chrome/geom.rs` (`Badge`, `badge`), `src/chrome/draw.rs` (draw `Badge::Mic`).

**Produces:** `PanelAction::Mic(bool)`; `blocked_actions(site, allowed, kept, private, blocked, mic: bool)`; `panels::blocked(hosts, asked: bool, actions, on)`; `Badge::Mic`; `badge(blocked: usize, asked: bool) -> Badge`.

- [ ] Tests: `mic_button` (web site, not private: contains `("Allow microphone", Mic(true))` right after the keep button; with `mic=true` → `("Stop allowing microphone", Mic(false))`), `private_has_no_mic_button`, `blocked_site_has_no_mic_button`, `no_site_no_mic_button`; `badge(0, true) == Badge::Mic`, `badge(3, true) == Badge::Mic`, `badge(3, false) == Badge::Count(3)`.
- [ ] FAIL → implement. `blocked(..., asked: true, ...)` puts `"This site asked for the microphone"` (heading class) above the existing heading. Draw `Badge::Mic` as the dot in `STAR_ON` followed by `"mic"` in `STAR_ON`, same geometry as Count. Update existing callers/tests for the new parameters. PASS, clippy, commit `feat: microphone button and hint in the dot's panel`.

### Task 3: permission requests and wiring

**Files:** Modify `src/web.rs` (settings + pure decision fn), `src/window.rs` (handler, mark, `set_mic`, `mic_asked`), `src/chrome/mod.rs` (info, panel action, open panel), README (one line under the dot's panel description).

**Consumes:** Task 1, Task 2. **Produces:** `web::user_media_decision(audio: bool, video: bool, site_allowed: bool) -> bool`; `BrowserWindow::set_mic(&self, site: &str, on: bool)`, `BrowserWindow::mic_asked(&self) -> bool`; pure `window::asked_mark_kept(asked_site: &str, new_url: &str) -> bool`.

- [ ] Tests: `user_media_decision` (audio-only + allowed → true; audio+video+allowed → false; video-only → false; audio-only not allowed → false); `asked_mark_follows_site` (`asked_mark_kept("a.org", "https://x.a.org/p")` true, `("a.org", "https://b.org/")` false).
- [ ] FAIL → implement:
  - `settings()`: `set_enable_media_stream(true)`.
  - `View` gains `mic_asked: RefCell<Option<String>>` (the site that asked). In `connect_view`, `connect_permission_request`: if the request downcasts to `UserMediaPermissionRequest`, site = `site_of_url(current page uri)`, allowed = `self.app.store.mic_allowed().contains(site)` (main store, also for private windows); `user_media_decision` → `allow()`/`deny()`; on a denied request that includes audio, set `mic_asked = Some(site)` and `chrome.refresh()`. Any other request: `deny()`. Return `true`.
  - On `LoadEvent::Committed`, clear `mic_asked` unless `asked_mark_kept`.
  - `set_mic(site, on)`: not in private windows; `app.store.allow_mic`; when `on`, clear marks for that site and `reload()` views whose site is `site`.
  - `mic_asked()`: the current view's mark is `Some`. Chrome info gains `asked: bool` from it; `badge_text` uses `badge(blocked, asked)`; `open_blocked_for` passes `mic` (`main_store().mic_allowed().contains(site)`) and `asked`; `panel_action` `Mic(on)` → `w.set_mic(&site, on)`, close popup.
- [ ] `cargo test --lib`, clippy `-D warnings`, fmt → PASS; commit `feat: sites you allow can use the microphone`.
- [ ] Manual (owner, on the Mac): a mic test page (e.g. https://webcammictest.com/check-mic.html) → refused, dot shows mic → Allow microphone → reload asks again → mic works.
