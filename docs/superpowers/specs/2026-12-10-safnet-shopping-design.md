# SafNet Search stage 3: Shopping — design

_2026-12-10. Follows the search design
(`2026-12-08-safnet-search-design.md`, "Shopping"); this document replaces
that section where they differ._

> **Outcome (2026-12-10):** not built. The live probe priced 0 of 49 store
> pages (engines return category/search/review pages; big stores refuse or
> fill prices with scripts; eBay refused). The owner chose to remove the
> Shopping tab. The partial work (fetcher, product reader, probe) is parked
> on branch `shopping`.

## Why
The owner wants the Shopping tab to answer two things: what's out there for
this item, and where it's cheapest. They asked that it **show pictures of the
items and their prices**, on the tab itself, without extra steps.

## What changed from the 12-08 design (owner decisions, 2026-12-10)
- **Prices show right away.** The 12-08 rule ("product pages are fetched only
  when the user presses Compare prices") is replaced: opening the Shopping
  tab for a search fetches the top store pages at once (owner chose this,
  knowing each of those stores sees the visit).
- **Built in SafNet (approach A), not as a SearXNG engine.**
- **How SafNet introduces itself to stores (owner chose):** the product-page
  fetcher sends the same User-Agent SafNet's web views send when the user
  browses (WebKitGTK's default for this SafNet build, read from the
  WebView settings at run time, not hard-coded). Not "SafNet" alone (most
  big stores would refuse it), and never another browser's UA.
- Store sources in SearXNG are thin: only eBay (shipped `inactive` upstream;
  a plain fetch of ebay.com returns eBay's error page) and Geizhals (German).
  So product pages found by the Pages engines are the main source.

## Goals
- `safnet://search?q=…&tab=shopping` shows a grid of products: **picture,
  name, price, store**, drawn in the drop style like the Images grid.
- The tab appears at once with placeholder cards; each card fills in as its
  store answers. A slow or dead store never holds up the others.
- Listings that are the same item are grouped into one card, cheapest store
  first, with the other stores and prices listed under it ("3 stores").
- Clicking a card (or a store line in it) opens that store's product page.
- A quiet line under the grid: "Prices come from the stores SafNet could
  reach, and may have changed."

## Non-goals
- Matching Google Shopping. Stores that refuse SafNet just don't appear.
- Price history, alerts, shipping cost, currency conversion, filters/sorting
  beyond cheapest-first.
- Reviews, ratings, "deals".

## Anti-goals (a failure even if it works)
- Sending cookies, a referrer, or anything identifying beyond what a fetch
  inherently reveals (the user's IP) to the stores.
- Pretending to be another browser to get past a store's bot wall (no
  browser impersonation, no challenge solving). SafNet identifies itself
  honestly.
- Showing a price that wasn't on the store's page (no guessing, no scraping
  random "$" strings out of text).
- Ads or sponsored listings, AI summaries.
- The page loading anything from outside `safnet:` itself (strict CSP holds).

## Constraints
- Existing SafNet rules: `safnet:` pages are display-isolated with a strict
  CSP; outside fetches happen only in SafNet's own Rust code; blocked sites
  are never fetched or shown; private windows save nothing.
- Fetch rules are the thumbnail fetcher's (`src/thumb.rs`), except the User-Agent (above): http/https only,
  no cookies, no referrer, at most 3 redirects each checked against the
  block list, overall deadline, size cap.
- Keyless and free; public code.

## Design

### Finding product pages
1. Ask the local search service (category `general`, the Pages engines) for
   the query as typed. Claude's call: no added words like "buy" or "price";
   the builder may test whether adding one finds more product pages, and
   adopt it only if it clearly does.
2. Also ask for `ebay` if the builder finds that enabling it in
   `safnet-search`'s settings.yml returns real listings; if not, leave it off.
   eBay results already carry price + thumbnail, so they need no page fetch.
3. Drop blocked sites, then take the **first 10** results (Claude's call)
   whose site isn't obviously not-a-store (Wikipedia, YouTube, Reddit, news;
   a small built-in skip list — builder's call on the list).

### Reading a product page
- New module (e.g. `src/shop.rs`). For each of the 10 URLs, on a worker
  thread, fetch the page with the thumbnail fetcher's rules but accepting
  `text/html`, capped at ~1.5 MB and ~6 s (builder may tune).
- Read **schema.org Product data** only: JSON-LD `<script
  type="application/ld+json">` blocks (including `@graph` and arrays), taking
  `Product` → `name`, `image`, `offers` (`Offer` or `AggregateOffer`:
  `price`/`lowPrice`, `priceCurrency`, `availability`), plus `gtin*`, `mpn`,
  `sku`, `brand` for grouping. Fallback: Open Graph `product:price:amount` /
  `og:price:amount` + `og:image` + `og:title`. Nothing else.
- A page with no price from those sources gives no card (its placeholder
  quietly goes away). Out-of-stock offers are shown, marked "Out of stock",
  and sorted after in-stock ones.
- Store name: the site's `Organization`/`seller` name if given, else the
  site (e.g. `bestbuy.com`).
- Pictures go through the existing `safnet://thumb?url=…`, so blocked-site and
  size rules already apply.

### The page (progressive fill)
- `safnet://search?q=…&tab=shopping` returns at once: search field, tabs,
  and 10 placeholder cards (drop-shaped grey shimmer, no motion if the user
  prefers reduced motion).
- A small bundled script (`safnet://shop/shop.js`, same pattern as Maps'
  `maps.js`: no inline script, CSP unchanged in spirit) asks
  `safnet://shop/item?u=<url>` for each card in parallel. Each answer is a
  small JSON object (name, image thumb URI, price, currency, store, stock,
  grouping keys) or "none".
- The script fills cards as answers arrive, then regroups: two listings are
  the same item if they share a GTIN/MPN, or (failing that) their names
  match closely after normalising (case, punctuation, brand word order) —
  builder's call on the exact rule; when unsure, keep them apart (two cards
  is better than a wrong merge). Within a group: cheapest first; the card
  shows the cheapest picture/price and "from N stores".
- Prices in different currencies are never compared; cards sort by price
  within the most common currency, others after.
- When every item has answered (or timed out) and nothing has a price:
  "SafNet couldn't find prices for this. Try different words, or search
  Pages." (link to the Pages tab).
- "More" at the bottom: the next 10 product pages (page 2 of the Pages
  search), appended the same way.
- If the search service is down: same note as the other tabs.

### Privacy and safety
- `safnet://shop/item` is only answered for requests from SafNet's own
  `safnet://search` page (same guard the Maps endpoints use), and only for
  web URLs not on the block list; at most ~20 in flight per page.
- The JSON SafNet returns is built from parsed values (escaped by the
  script as text, never inserted as HTML); prices are parsed as numbers.
- Private windows: nothing saved (no cache of product data on disk).
- Debug log never prints full product URLs (SafNet's existing rule).

### Build order (Claude's call)
1. **Spike first (throwaway):** search + product-data reading over the 5
   live searches below, no page. Report to the owner, per search, how many
   of the 10 pages gave a price and which stores. The owner sees the
   numbers before the grid is built; if they're poor (rough bar: most
   searches give prices from 3+ stores), we change course first (eBay,
   query word, more pages) — that's a new conversation, not a builder call.
2. Then the real module, endpoint, page and script, test-first.

### Smaller calls (Claude's, from the review)
- `safnet://shop/item` replies with `Access-Control-Allow-Origin:
  safnet://search`, like the Maps endpoints, and uses the same guard.
- The Shopping page's CSP is the Maps page's pattern: `script-src` limited
  to `safnet:` files, no inline script, `connect-src` only `safnet:`.
- "More" asks the Pages search for its next page and uses the next 10
  usable results not already shown on the tab.

### Testing
- Unit tests for the product-data reader against saved sample pages
  (JSON-LD Product, `@graph`, AggregateOffer, OG-only, no-price, malformed
  JSON), the grouping rule, currency handling, and the endpoint guard.
- Local test server tests for the fetch rules (cookies, referrer, redirects
  to blocked sites, size cap), like thumb.rs's.
- A live check during the build: 5 common searches (e.g. "airpods",
  "usb c cable", "running shoes", "coffee grinder", "lego") and a note of
  how many cards got prices and from which stores; reported to the owner.
- Owner test on the Mac.

## Left to the builder
- Skip list of non-store sites; whether to add a word to the query.
- Whether eBay via SearXNG works well enough to enable.
- Exact grouping rule, timeouts, caps, card layout within the drop style
  (match the Images grid and newtab.css).
- Module/file names.
