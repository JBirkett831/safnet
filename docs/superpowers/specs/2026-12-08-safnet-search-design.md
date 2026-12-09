# SafNet Search — design

Date: 2026-12-08. Owner picked approach A (SearXNG underneath) and said
"start building" (stage 1).

## Why
The owner wants SafNet to have its own search engine instead of DuckDuckGo:
they dislike DuckDuckGo's look and its AI answers. They want search in the
Safyre drop style, with Pages, Images, Videos, Shopping and Maps, and the
maps drawn in the drop style too, not someone else's embedded map.

## Who it's for
Everyone who installs Safyre OS. It runs entirely on each person's own
machine: there is no Safyre server between the user and the sources, and
nobody pays for anything.

## Goals
- `safnet://search` is SafNet's own results page, drawn in the drop style,
  with five tabs: **Pages, Images, Videos, Shopping, Maps.**
- SafNet search becomes the default search for the address bar. DuckDuckGo,
  Startpage, Brave and Custom stay in "Search engine…" (`search` pref
  value `safnet`, the new default).
- Results are merged from several engines, so no single engine sees every
  search and search keeps working when one engine breaks.
- No AI answers, no ads, no tracking redirects. Sites on the user's block
  list never appear in results.
- Maps: OpenStreetMap data drawn by SafNet in drop colours and shapes,
  with place search and a "save this region" option for offline use.
- Shopping: browse what's for sale and compare prices for the same item
  across stores, cheapest first.

## Non-goals
- Our own web crawl or index.
- Accounts, sync, search history kept by the search service, or
  personalised results.
- Directions/routing on the map (could come later).
- Matching Google Shopping's completeness.

## Anti-goals (a failure even if it works)
- Any Safyre-run server, or any paid key shipped in the public code.
- Web pages able to reach the local search service (or read the user's
  searches through it).
- AI-generated answers anywhere on the page.
- The page looking like SearXNG or any engine.

## Constraints
- Code is public (github.com/JBirkett831/safnet); packages build in the
  owner's COPR from safyre-os. SearXNG isn't in Fedora, so it must be
  packaged there.
- Everything must work keyless and free.
- The engines being queried don't officially allow this; they may
  rate-limit or change their pages. SearXNG's upstream fixes these; we
  pick up fixes by updating the package.
- Existing SafNet rules hold: SafNet makes no connections on its own apart
  from the two filter lists (searching is the user's own act); `safnet:`
  pages are display-isolated and load no outside resources unless this
  design says so.

## Approaches
- **A. SearXNG underneath (picked).** Package SearXNG; it runs locally and
  does the multi-engine querying and merging. SafNet draws all results.
  Picked because the constantly breaking part (reading engines' and stores'
  result pages) is maintained by a large community.
- B. Write the engine-reading code into SafNet. One program, but every
  engine/store change breaks a source until we ship a fix; the owner
  would carry that maintenance.
- C. A now, replace weak parts (likely shopping) with our own code later.
  Not planned unless shopping in A proves weak.

## Design

### The local search service
- New package `safnet-search` (in safyre-os packages/): SearXNG at a
  pinned upstream commit plus its Python dependencies (bundled if
  Fedora lacks them), and Safyre's settings file.
- It listens on a **Unix socket** in the user's runtime dir (not a TCP
  port), started on demand by a systemd **user** socket unit, so it uses
  nothing until the first search and no web page can reach it.
- Settings: JSON output on; its own web UI unused; limiter off (single
  user); engines chosen per tab (see below); safe search off by default,
  user-settable later; no logging of queries; `secret_key` generated per
  machine at first start.
- SafNet `Requires` (or `Recommends` — builder's call, see below)
  `safnet-search`.

### The results page
- SafNet's `safnet:` scheme handler serves `safnet://search?q=…&tab=…&p=…`:
  Rust code asks the socket for JSON, drops results whose site is blocked,
  and renders the HTML, the same way the new tab page is built (inline CSS,
  strict CSP). Typing a search in the bar goes here when the pref is
  `safnet`.
- Layout: the search field at top, the five tabs under it, then results.
  ```
        ( search words…               )
     Pages  Images  Videos  Shopping  Maps
     ─────
     Result title
     site.com · two-line snippet
  ```
  - Pages: title, site, snippet; next page at the bottom.
  - Images: grid of thumbnails; click shows it larger with its page link.
  - Videos: thumbnail, title, length, site.
  - Shopping and Maps: below.
- No answer boxes or infoboxes in v1 (Claude's call: keeps it simple and
  guarantees nothing AI-like slips in).
- Result links go straight to the site, never through an engine's
  redirect.
- Thumbnails (images, videos, shopping) are outside resources. SafNet's
  scheme handler fetches them itself (`safnet://thumb?url=…`: http/https
  only, images only, size-capped, no cookies or referrer), so the page
  itself loads nothing from outside. (Changed from SearXNG's image proxy
  in planning: its links need the per-machine secret.)
- Until stages 2 and 3 ship, the Shopping and Maps tabs say "Coming soon."
- History (Claude's call: keeps today's behaviour): in normal windows a
  search is saved to history and comes back in address-bar suggestions as
  it does now with DuckDuckGo (`records_visit` in src/window.rs needs a
  special case for `safnet://search`). Private windows: nothing saved.
- People who already chose a search engine keep it; only those who never
  chose (no `search` pref) get SafNet search (Claude's call).
- If the service isn't installed or no engine answers: a drop-styled note
  saying so, with a link to search DuckDuckGo instead for this one search.

### Maps
- The Maps tab draws OpenStreetMap vector data with MapLibre GL JS,
  bundled with SafNet (no CDN), in a Safyre drop style (colours/shapes for
  water, land, roads, parks, labels) — designed with the owner before
  building.
- Map data: from a free keyless vector tile source (OpenFreeMap is the
  first choice), fetched by SafNet's scheme handler, not by the page.
- Place search: SearXNG's OpenStreetMap/Photon engines; results shown as
  drop pins with a list beside the map.
- "Save this region": downloads the visible area's map data into a local
  file under SafNet's data dir; saved regions are drawn from disk with no
  network. A list of saved regions with remove (×).

### Shopping
- Sources: SearXNG engines that return store listings (eBay is known to
  exist; the builder lists what else works), plus prices read from the
  structured product data (schema.org `Offer`) on product pages found by
  the Pages engines for the same search.
- **Owner's decision:** product pages are fetched only when the user
  selects "Compare prices" (never automatically), with no cookies or
  referrer, and a capped number of pages per search.
- Shows a grid: image, name, price, store. Listings that look like the
  same item are grouped, with the cheapest store first.
- Honest about gaps: a quiet line saying prices come from the stores
  SafNet could reach.

### Keeping it working
Engines break often, so the plan includes a script in safyre-os that moves
`safnet-search` to SearXNG's latest commit, rebuilds it and runs a smoke
search, and Claude runs it whenever search stops returning results or
about monthly (Claude's call). Python libraries come from Fedora where
possible so they update on their own; only the missing ones are bundled.

### Stages (each shippable)
The first build plan covers **stage 1 only** (Claude's call). Before
stage 2, the drop map style is designed with the owner; stage 3 is
planned after that.

1. `safnet-search` package + results page with Pages, Images, Videos, and
   the default switched to SafNet search.
2. Maps.
3. Shopping.

## Left to the builder
- Exact SearXNG engine list per tab (start: Pages = Bing, Google, Brave,
  Mojeek, Qwant; Images/Videos = their image/video engines).
- Packaging details: bundled vs Fedora Python deps, which WSGI server
  serves the socket.
- How "same item" grouping works in shopping.
- Page CSS details within the drop style (match newtab.css).
- Requires vs Recommends for `safnet-search` (lean: Requires, since it's
  the default search).
