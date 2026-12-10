# SafNet Maps (SafNet Search stage 2) — design

_2026-12-10. Status: draft for owner approval. Parent design:
`2026-12-08-safnet-search-design.md` (its Maps section still holds, except where
this document is more specific)._

## Intent
The owner wants SafNet's own map, drawn in Safyre's black-and-white drop style,
not someone else's embedded map. Picking a place should feel like meniscus: a
ripple on the map, then a round drop **rises out of that spot** holding the place's
information, and that drop **is a real drop on the meniscus desk**, its own thing
like a SafNet tab, so several places can sit side by side to compare.

## Owner decisions (2026-12-10)
- **Map style A "Paper"** (mockup: `.superpowers/brainstorm/mockups/map-style.html`):
  near-white land like the meniscus page, pale grey water, dotted parks, one black
  "ink" line for main roads, grey minor streets, light grey buildings with a faint
  outline, black labels (parks/water italic grey). No colour.
- **Selecting a place:** a ripple spreads from the spot, then a round drop rises out
  of it with the place's information. The drop is its own window/drop in meniscus.
- **Each selected place gets its own drop** (to compare). Selecting a place whose
  drop is already open brings that drop forward instead of making a second one.
- **Approach A** (below): place drops are extra SafNet windows, and meniscus grows
  them from the clicked point.

## Goals
- Maps tab on `safnet://search` (today "Coming soon.") shows an interactive map:
  pan, zoom (scroll/pinch), drawn with MapLibre GL JS bundled with SafNet (no CDN),
  style A.
- Searching on the Maps tab finds places (via the local safnet-search service) and
  shows them as small round glass drops on the map, with a list beside the map.
- Clicking a result drop (or list row): ripple at that point on the map → a new
  SafNet "place" window opens and meniscus grows its drop out of that point,
  wired to SafNet's drop.
- The place drop shows: name, kind of place, address, opening hours, phone,
  website (whatever OpenStreetMap has; missing fields are simply left out), and
  three actions: **Open website** (new SafNet tab), **Copy address**,
  **Show on map** (pans SafNet's map to it and brings SafNet forward).
- Map data from a free keyless vector tile source (OpenFreeMap first choice),
  fetched by SafNet's scheme handler, not by the page (parent design).
- "Save this region" for offline use, with a saved-regions list and remove (×)
  (parent design).

## Non-goals
- Directions/routing, traffic, transit, street-level photos, reviews/ratings.
- Place drops surviving SafNet being closed (approach C rejected: closing SafNet
  closes its place drops).
- Remembering open place drops across SafNet restarts.
- A dark/night map style.

## Anti-goals
- Any Safyre server or paid key; the page itself contacting tile/place servers
  directly (all fetches go through SafNet, like the rest of SafNet Search).
- The map looking like a recoloured Google/OSM default: it must read as the
  meniscus page.
- Place drops piling up uncontrollably: each place at most one drop.

## Constraints (found)
- SafNet: Rust + GTK4 + WebKitGTK 6 (`~/safnet`); search results page is
  `src/search_page.rs` (tabs incl. `Tab::Maps`, "Coming soon." today); SafNet
  already talks to meniscus on `$XDG_RUNTIME_DIR/meniscus-motion.sock`
  (`src/shape.rs`: sends `shape`, hears `shape <n> <a> <b> <exp>`).
- meniscus (`~/meniscus`): `shell/motion_socket.rs` reads lines from apps (max line
  64 bytes, max 4 KiB/frame), numbers each app's windows; meniscus already wires a
  new window to the app that opened it and has a Launch motion (bead along the
  wire, then swell) and page ripples.
- meniscus scales an app's picture inside its drop, so only meniscus can turn an
  app's surface point into a screen point.
- Place search runs through the local SearXNG service (`safnet-search` package in
  safyre-os); OpenStreetMap/Photon engines are not enabled yet.
- Fallback session (Niri) has no motion socket: place windows are ordinary small
  windows, no rise effect, everything else works.

## Approaches
- **A. Extra SafNet windows + meniscus grows them from the clicked point (chosen).**
  SafNet tells meniscus the point; a small new meniscus motion "rise".
- B. Same windows, no meniscus change: they arrive by the normal Launch motion
  from SafNet's drop. Cheaper; drop doesn't come out of the ripple. (Kept as the
  automatic fallback when meniscus doesn't answer.)
- C. Separate place program. Rejected: extra package for nothing the owner wants.

## Design
### 1. The map page (SafNet)
- Maps tab renders a full-height map with a result list on one side, MapLibre GL JS
  vendored into SafNet's resources (pinned version, licence file).
- Style A as a MapLibre style JSON in SafNet (Claude's call: hand-written against
  the OpenMapTiles schema OpenFreeMap serves). Label font: whatever SafNet's search
  page uses, served locally as glyph PBFs (builder's call how to produce them).
- Tiles/glyphs/sprites are requested through a SafNet scheme (e.g.
  `safnet://tiles/...`) that SafNet's handler fetches from OpenFreeMap with no
  cookies/referrer, or serves from a saved region on disk.
- Result drops: small round glass drops (white body, grey rim, highlight), drawn
  as a MapLibre symbol layer or HTML markers (builder's call).
- Ripple: on select, concentric thin black rings spread and fade from the point
  (~600 ms), in the page.

### 2. Place drop (SafNet)
- A new SafNet window kind "place": small, round-content layout designed for a
  circular drop (content inset to the inscribed circle; uses `shape` lines like
  other SafNet windows). Content drawn in the drop style (black on near-white).
- One window per place id (OSM type+id); re-selecting presents the existing one.
- Closing SafNet's last browser window closes its place windows.

### 3. Rise from the point (meniscus + SafNet)
- New line app → meniscus on the motion socket: `rise <window number> <x> <y>`,
  the point in that window's surface px (SafNet's browser window), sent just
  before SafNet maps the place window.
- meniscus: the next new toplevel from the same pid within 2 s plays a new
  **Rise** motion instead of Launch: it appears as a bead at that point's screen
  position, swells up and moves to where meniscus would have placed it, wire to
  the opener grows alongside. Respects `MENISCUS_MOTION=off` (no animation, just
  appears). Unknown/expired rise → normal Launch.
- Line fits the 64-byte limit.

### 4. Place search (safyre-os `safnet-search`)
- Enable SearXNG's OpenStreetMap and/or Photon engines for the "map" category
  (builder checks which answer, as stage 1 did); SafNet asks with category map and
  reads coordinates, name, address and OSM tags from the JSON.

### 5. Save this region
- As in the parent design: downloads the visible area's tiles (capped zoom and
  count, with a size estimate shown first) into SafNet's data dir; saved regions
  are served from disk with no network; list with ×.

## Calls made after the builder check (Claude's, 2026-12-10; owner may overrule)
1. **Place details:** search results rarely carry hours/phone/website, so when a
   place is **selected** SafNet makes one details lookup for it (Nominatim lookup
   with extra tags, or Overpass; builder picks), through SafNet's own fetcher with
   no cookies/referrer. Selecting is the user's act, same reasoning as searching.
   Fields still missing are left out.
2. **WebGL:** the first step of stage 1 is a check that MapLibre runs in SafNet's
   WebKitGTK on the Mac (WebGL, workers, the `safnet:` page's CSP). If it can't,
   building stops and comes back to the owner before any fallback is invented.
3. **Opening the Maps tab is a user act:** it loads the map (tiles) right away,
   centred on the last viewed area (first time: a whole-world view).
4. **Window rules:** "Open website" opens a tab in the place drop's opener window,
   or the most recently used browser window if the opener has closed. Place
   windows close when SafNet's **last** browser window closes, not when their
   opener does.
5. **`rise` coordinates:** SafNet sends the point in its browser window's surface
   px, having added the web view's offset inside the window and converted CSS px;
   meniscus applies its own drop scaling.
6. **Matching the rise:** pid + next new toplevel within 2 s is enough; SafNet
   sends `rise` immediately before mapping the place window, and a mismatch only
   animates the wrong window once (cosmetic).
7. **Save this region:** capped (builder sets the cap from OpenFreeMap's published
   terms, polite request rate); the size estimate is shown before downloading.

## Stages (each shippable)
1. Map page in style A + place search + result drops + ripple.
2. Place drops as their own windows (fallback B motion).
3. meniscus `rise` + SafNet sending it.
4. Save this region.

## Testing
- SafNet unit tests: style JSON valid; scheme handler serves tiles and refuses
  other hosts; search JSON → places parsing; one-window-per-place rule; `rise`
  line formatting.
- meniscus: motion-socket parsing of `rise`; Rise motion chosen within 2 s,
  Launch otherwise; offscreen screenshots of the rise.
- Owner on the Mac: search a place, select three results, see three drops rise
  from their spots, wired to SafNet; compare; close SafNet → all go.

## Left to the builder
MapLibre version, marker technique, glyph generation, place window size, exact
motion timings, tile cap numbers, which SearXNG engines.
