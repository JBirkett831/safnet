# SafNet: blocking sites — design (short)

Date: 2026-12-08. Approved by the owner ("approved, build it").

## Why
Shady pages hijack clicks and scripts (invisible full-page links, popunders,
delayed redirects) to send the owner to the same unwanted sites (e.g. porn).
The owner wants to block those sites so links or redirects to them never go
through.

## Approaches
- **A. Own block list (owner's pick).** Block sites by hand; enforced at the
  network filter and at navigation. Catches only sites already met.
- B. A + automatic hijack protection (stop cross-site redirects/new tabs
  without a click). Not built now.
- C. B + downloaded adult/scam domain list. Not built now (would add a third
  automatic download, against the spec's "only the two lists" rule).

## Design
- **Adding:** "Block this site" in the Blocked panel (the dot by the bar)
  blocks the current tab's site = registrable domain, all subdomains. The
  panel also has "Blocked sites…": the list with a remove (×) per site and a
  field to type a site (or URL; its registrable domain is taken) to block.
- **Enforcement, two layers:**
  1. WebKit content filter: one `block` rule per blocked site (any resource
     type, incl. documents, any frame) appended **after** the lists' rules and
     exceptions and the ping rule, so no exception undoes it. The list rule
     cap shrinks by the number of block rules. Rebuilt (async) when the list
     changes.
  2. `decide-policy` for navigation and new-window actions: a target whose
     site is blocked → ignore and show the blocked page (works instantly,
     before the filter recompiles). A main-frame load that fails because the
     content filter blocked it (e.g. a server redirect to a blocked site) also
     shows the blocked page.
- **Blocked page:** `safnet://blocked?site=<site>` in the drop style (like
  the new tab page, no external resources): "SafNet stopped *site* · You
  blocked this site." and an **Unblock** button. Unblock works only from
  SafNet's own page (web pages can't reach `safnet:`); after unblocking it
  goes back (or to the new tab page). Never recorded in history.
- **Allow this site** (ad blocking off) does not override a user block.
- **Store:** `sites.blocked` column; `block(site, bool)`, `blocked() -> set`.
  Private windows read and write the main store's list. **Forget everything
  keeps the block list** (Claude's call: a protection setting, not a trace).

## Non-goals
Automatic hijack protection, downloaded lists, blocking by keyword/path.

## Left to the builder
Exact rule regex, panel layout, how Unblock is wired from the safnet page.
