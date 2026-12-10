# SafNet

SafNet is the private web browser for [Safyre OS](https://github.com/JBirkett831/safyre-os),
built on WebKitGTK 6 and written in Rust. It is shaped for the meniscus drop
desktop: the page fills the drop, one glass bar floats near the bottom, and
tabs are glass beads along the bottom curve (hover one for its name). Ctrl+H
hides the beads and the bar so only the page shows; they come back while
you type an address (Ctrl+L), find (Ctrl+F) or use a panel.

## Private by default

- Ads and trackers are blocked with EasyList and EasyPrivacy, built into
  WebKit's content filter. The lists ship with SafNet and are refreshed once a
  week; that is the only connection SafNet makes on its own.
- Third-party cookies are refused and WebKit's tracking prevention is on.
- Sites you sign into stay signed in; every other site's cookies and data are
  wiped when SafNet closes (also after a crash). "Forget everything" clears
  history and all sign-ins.
- Private windows (Ctrl+Shift+P) save nothing and start fresh each time.
- No telemetry, no accounts, no sync, no remote search suggestions.

## Search

Typing words in the address bar uses SafNet search. It runs on a local
SearXNG service (package `safnet-search`) on your own machine: there is no
Safyre server. Results are merged from several engines (Bing, Brave,
DuckDuckGo, Mojeek), there are no AI answers, and blocked sites are never
shown. Other engines can be chosen in "Search engine…".

## Maps

The Maps tab draws the map from OpenFreeMap (OpenMapTiles data, ©
OpenStreetMap contributors). Place search goes through the local SafNet
search service, and place details come from Nominatim. SafNet fetches all of
it itself; the page never contacts anyone. "Save this region" keeps the
current area for offline use in `~/.local/share/safnet/maps/regions`
(`$XDG_DATA_HOME/safnet/maps/regions`). Private windows save nothing.

## Blocking sites

"Block this site" in the panel by the address bar (or "Blocked sites…") stops
a site and all its subdomains completely: typed addresses, links, redirects,
popups, hidden frames and images. SafNet shows a "stopped" page with an
Unblock button instead.

## Microphone

Sites can't use the microphone until you choose "Allow microphone" in the
panel by the address bar. When a site asks and isn't allowed, the dot shows
"mic" and the panel says so; allowing reloads the page so it can ask again.
The camera, location and notifications are always refused.

## Building

Needs `gtk4-devel` and `webkitgtk6.0-devel` (Fedora names) and a Rust
toolchain:

```sh
cargo build --release
./target/release/safnet https://example.com
```

`cargo test` runs the unit tests. Packaging for Safyre OS lives in the
safyre-os repo (`packages/safnet`).

## License

MIT
