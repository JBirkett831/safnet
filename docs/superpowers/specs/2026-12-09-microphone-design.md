# SafNet: microphone per site — design (short)

Date: 2026-12-09. Owner asked: "let microphone permissions be enabled for
sites inside the dot"; picked "hint on the dot" for unallowed requests.

## Why
Today SafNet has no `permission-request` handler, so WebKit refuses every
microphone request and the mic can't work on any site.

## Approaches
- **A. Per-site allow in the dot's panel, quiet hint when refused (picked).**
- B. Pop-up asking on every request: quicker, but any site can pop it up.
- C. Refuse silently; allow only from the panel: the person has to know.

## Design
- **Panel (web pages only):** "Allow microphone" / "Stop allowing
  microphone" for the current site (registrable domain, as for Keep/Allow).
- **Requests:** a `UserMediaPermissionRequest` for audio only, from a page
  whose site is allowed → allow; everything else (camera, audio + camera,
  any other permission kind) → deny, as now.
- **Hint:** a refused microphone request marks the tab; while marked, the
  dot shows a small mic mark and the panel's first line reads "This site
  asked for the microphone" above the Allow button. The mark clears on the
  next navigation to another site, or when allowed (the page is reloaded so
  it can ask again).
- **getUserMedia must exist:** WebKit's `enable-media-stream` setting is
  turned on (it is off by default in WebKitGTK).
- **Store:** `sites.mic` column (migration like `blocked`); `allow_mic(site,
  bool)`, `mic_allowed() -> set`. Private windows read the main store's
  choices and don't save new ones (button hidden in private windows, like
  Keep). **Forget everything** clears mic marks along with kept/allowed.

## Non-goals
Camera, location, notifications, screen sharing; per-device choice.

## Left to the builder
Mic mark drawing within the drop style; exact panel order.
