//! Pure geometry and colour decisions for the chrome: tested without GTK.

use crate::outline::{self, Circle, Layout, Rect};

/// How long the bar takes to tuck away or come back.
pub const TUCK_MS: f64 = 180.0;
/// The pointer this close to the bar's home brings it back.
pub const NEAR_PX: f64 = 90.0;
/// Hover names are cut to this many characters.
pub const NAME_MAX: usize = 32;
/// Radius of the × on a hovered bead.
pub const CLOSE_R: f64 = 6.0;
const PAD: f64 = 10.0;
const GLYPH: f64 = 18.0;
const LOCK: f64 = 14.0;
const GAP: f64 = 8.0;

/// What the bar shows for a URL: host + path, no scheme, query or "www.".
pub fn display_address(url: &str) -> String {
    let (host, path) = address_parts(url);
    host + &path
}

/// The bar's address as (host, path): no scheme, sign-in part, query, fragment,
/// leading "www." or trailing "/". The host is always shown whole; only the path
/// may be cut to fit.
pub fn address_parts(url: &str) -> (String, String) {
    if let Some(q) = crate::search_page::query_of(url) {
        return (q, String::new());
    }
    if url.starts_with("safnet://") || url == "about:blank" {
        return (String::new(), String::new());
    }
    let Some((_, rest)) = url.split_once("://") else {
        return (String::new(), url.to_string());
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.strip_prefix("www.").unwrap_or(host);
    (host.to_string(), path.trim_end_matches('/').to_string())
}

/// What the field holds when editing the address: the query on a search page,
/// nothing on other safnet pages, the URL otherwise.
pub fn bar_text(url: &str) -> String {
    if let Some(q) = crate::search_page::query_of(url) {
        q
    } else if url.starts_with("safnet://") {
        String::new()
    } else {
        url.to_string()
    }
}

/// `s` cut to `max` characters, ending in "…" when cut.
pub fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Cubic ease-out on 0..1.
pub fn ease_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// The tuck amount `elapsed_ms` into an animation from `from` to `to`.
pub fn tuck_at(from: f64, to: f64, elapsed_ms: f64) -> f64 {
    from + (to - from) * ease_out(elapsed_ms / TUCK_MS)
}

/// Where the bar rests: away (1) when Ctrl+H hid it and nothing needs it
/// (`busy`: typing an address, finding, or a panel open), else home (0).
pub fn rest_tuck(hidden: bool, busy: bool) -> f64 {
    if hidden && !busy { 1.0 } else { 0.0 }
}

/// A layout computed at tuck 0, moved down by the tuck amount.
pub fn tucked(l: &Layout, tuck: f64) -> Layout {
    let dy = outline::tuck_drop(tuck);
    let down = |c: Circle| Circle { y: c.y + dy, ..c };
    Layout {
        bar: Rect {
            y: l.bar.y + dy,
            ..l.bar
        },
        beads: l.beads.iter().map(|&c| down(c)).collect(),
        plus: down(l.plus),
        progress: l.progress.map(down),
        bead_scroll_max: l.bead_scroll_max,
    }
}

/// Whether (`x`, `y`) lies within `d` px of `r`.
pub fn near(r: &Rect, x: f64, y: f64, d: f64) -> bool {
    let dx = (r.x - x).max(x - (r.x + r.w)).max(0.0);
    let dy = (r.y - y).max(y - (r.y + r.h)).max(0.0);
    dx.hypot(dy) <= d
}

/// Where each control sits in the bar, left to right.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BarParts {
    pub back: Rect,
    pub lock: Rect,
    pub address: Rect,
    /// The blocked count (or the find count); None when it shows nothing.
    pub badge: Option<Rect>,
    pub star: Rect,
    pub forward: Rect,
}

/// The bar's controls; `badge_w` is the badge's width, 0 for none.
pub fn bar_parts(bar: Rect, badge_w: f64) -> BarParts {
    let slot = |x: f64, w: f64| Rect {
        x,
        y: bar.y,
        w: w.max(0.0),
        h: bar.h,
    };
    let right = bar.x + bar.w;
    let back = slot(bar.x + PAD, GLYPH);
    let lock = slot(back.x + GLYPH + 4.0, LOCK);
    let forward = slot(right - PAD - GLYPH, GLYPH);
    let star = slot(forward.x - 4.0 - GLYPH, GLYPH);
    let badge = (badge_w > 0.0).then(|| slot(star.x - GAP - badge_w, badge_w));
    let start = lock.x + LOCK + 6.0;
    let end = badge.map_or(star.x, |b| b.x) - GAP;
    BarParts {
        back,
        lock,
        address: slot(start, end - start),
        badge,
        star,
        forward,
    }
}

/// What a point over the chrome is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Back,
    Address,
    Badge,
    Star,
    Forward,
    /// The bar outside its controls.
    Bar,
    Bead(usize),
    /// The × on the hovered bead.
    Close(usize),
    Plus,
    Progress,
    /// The bead row between beads (for the wheel).
    Row,
}

/// The x range of bead centres the row shows at scroll `s`.
pub fn row_span(l: &Layout, s: f64) -> (f64, f64) {
    let first = l.beads.first().unwrap_or(&l.plus).x + s;
    let last = l.progress.unwrap_or(l.plus).x + s;
    (first, first + (last - first - l.bead_scroll_max).max(0.0))
}

/// The bead under (`x`, `y`): the nearest shown bead whose circle holds it.
pub fn bead_at(l: &Layout, s: f64, x: f64, y: f64) -> Option<usize> {
    let (lo, hi) = row_span(l, s);
    l.beads
        .iter()
        .enumerate()
        .filter(|(_, c)| c.x >= lo - 0.5 && c.x <= hi + 0.5)
        .map(|(i, c)| (i, (c.x - x).hypot(c.y - y)))
        .filter(|&(i, d)| d <= l.beads[i].r)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The bead to hover at (`x`, `y`): the hovered one stays hovered while the
/// pointer is on its ×, which reaches outside the bead.
pub fn hover_at(l: &Layout, s: f64, hovered: Option<usize>, x: f64, y: f64) -> Option<usize> {
    let on_close = |i: usize| {
        l.beads.get(i).is_some_and(|c| {
            let (cx, cy) = close_spot(c);
            (cx - x).hypot(cy - y) <= CLOSE_R
        })
    };
    match hovered {
        Some(i) if on_close(i) => Some(i),
        _ => bead_at(l, s, x, y),
    }
}

/// The centre of the × on bead `c`.
pub fn close_spot(c: &Circle) -> (f64, f64) {
    (c.x + c.r * 0.7, c.y - c.r * 0.7)
}

/// What (`x`, `y`) is on; `hovered` is the bead showing its ×.
pub fn hit(
    l: &Layout,
    parts: &BarParts,
    s: f64,
    hovered: Option<usize>,
    x: f64,
    y: f64,
) -> Option<Hit> {
    let inside = |r: &Rect| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
    let on = |c: &Circle, r: f64| (c.x - x).hypot(c.y - y) <= r;
    if let Some(i) = hovered
        && let Some(c) = l.beads.get(i)
    {
        let (cx, cy) = close_spot(c);
        if (cx - x).hypot(cy - y) <= CLOSE_R {
            return Some(Hit::Close(i));
        }
    }
    if inside(&l.bar) {
        let controls = [
            (Some(parts.back), Hit::Back),
            (Some(parts.lock), Hit::Address),
            (Some(parts.address), Hit::Address),
            (parts.badge, Hit::Badge),
            (Some(parts.star), Hit::Star),
            (Some(parts.forward), Hit::Forward),
        ];
        let found = controls
            .iter()
            .find(|(r, _)| r.as_ref().is_some_and(inside))
            .map(|&(_, h)| h);
        return Some(found.unwrap_or(Hit::Bar));
    }
    if l.beads.is_empty() {
        return None;
    }
    if let Some(i) = bead_at(l, s, x, y) {
        return Some(Hit::Bead(i));
    }
    let (lo, hi) = row_span(l, s);
    let shown = |c: &Circle| c.x >= lo - 0.5 && c.x <= hi + 0.5;
    if shown(&l.plus) && on(&l.plus, l.plus.r) {
        return Some(Hit::Plus);
    }
    if l.progress.is_some_and(|p| shown(&p) && on(&p, p.r)) {
        return Some(Hit::Progress);
    }
    let r = l.plus.r;
    let top = l
        .beads
        .iter()
        .chain([&l.plus])
        .map(|c| c.y)
        .fold(f64::MAX, f64::min)
        - r;
    let bottom = l
        .beads
        .iter()
        .chain([&l.plus])
        .map(|c| c.y)
        .fold(f64::MIN, f64::max)
        + r;
    (x >= lo - r && x <= hi + r && y >= top && y <= bottom).then_some(Hit::Row)
}

/// The bead scroll nearest `s` that shows bead `i`.
pub fn keep_visible(l: &Layout, s: f64, i: usize) -> f64 {
    let Some(b) = l.beads.get(i) else {
        return s;
    };
    let (lo, hi) = row_span(l, s);
    let x0 = b.x + s;
    s.clamp(x0 - hi, x0 - lo).clamp(0.0, l.bead_scroll_max)
}

/// `a` moved `t` of the way to `b`.
pub fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t).round() as u8)
}

/// A bead's gradient colours (highlight, middle, rim): tinted 30 % toward the
/// tab's colour, or the blue-grey of the current tab.
pub fn bead_stops(colour: Option<[u8; 3]>, current: bool) -> [[u8; 3]; 3] {
    if current {
        return [[255; 3], [0xdf, 0xea, 0xf2], [0x9f, 0xb8, 0xc9]];
    }
    let base = [[255; 3], [0xe6; 3], [0xbd; 3]];
    match colour {
        Some(c) => [base[0], mix(base[1], c, 0.3), mix(base[2], c, 0.3)],
        None => base,
    }
}

/// What the bar shows after the address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    None,
    /// Green dot and the number blocked.
    Count(usize),
    /// Grey dot: nothing blocked on this page (opens the same panel).
    Quiet,
    /// The page was refused the microphone: a gold dot, "mic" and the number
    /// blocked, if any.
    Mic(usize),
}

/// The dot by the bar: on every page, since its panel also has Search
/// engine… and Blocked sites….
pub fn badge(blocked: usize, asked: bool) -> Badge {
    if asked {
        Badge::Mic(blocked)
    } else if blocked > 0 {
        Badge::Count(blocked)
    } else {
        Badge::Quiet
    }
}

/// The text after the dot.
pub fn badge_label(b: Badge) -> String {
    match b {
        Badge::None | Badge::Quiet => String::new(),
        Badge::Count(n) => n.to_string(),
        Badge::Mic(0) => "mic".into(),
        Badge::Mic(n) => format!("mic \u{b7} {n}"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Light,
    Dark,
    Private,
}

/// Private windows are always dark violet; others follow the system.
pub fn tone(dark: bool, private: bool) -> Tone {
    match (private, dark) {
        (true, _) => Tone::Private,
        (false, true) => Tone::Dark,
        (false, false) => Tone::Light,
    }
}

/// Whether the system asks for dark: GTK's prefer-dark or the colour scheme.
pub fn is_dark(prefer_dark: bool, scheme: Option<&str>) -> bool {
    prefer_dark || scheme == Some("dark")
}

/// Glass fill, RGBA.
/// The new tab page's background (data/newtab.css), for the stand-in page
/// shown while a new tab draws.
pub fn cover_colour(dark: bool) -> [f32; 4] {
    let [r, g, b] = if dark { COVER_DARK } else { COVER_LIGHT };
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

const COVER_LIGHT: [u8; 3] = [0xf8, 0xf8, 0xf6];
const COVER_DARK: [u8; 3] = [0x1e, 0x1e, 0x20];

pub fn glass(t: Tone) -> [f32; 4] {
    match t {
        Tone::Light => [1.0, 1.0, 1.0, 0.72],
        Tone::Dark => [40.0 / 255.0, 40.0 / 255.0, 46.0 / 255.0, 0.72],
        Tone::Private => [48.0 / 255.0, 36.0 / 255.0, 64.0 / 255.0, 0.80],
    }
}

/// Text colour on the glass, RGBA.
pub fn ink(t: Tone) -> [f32; 4] {
    match t {
        Tone::Light => [0.27, 0.27, 0.27, 1.0],
        Tone::Dark | Tone::Private => [0.92, 0.92, 0.94, 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::{BEAD_R, Outline, layout};

    #[test]
    fn bar_shows_query() {
        assert_eq!(
            address_parts("safnet://search?q=rust%20gtk"),
            ("rust gtk".to_string(), String::new())
        );
        assert_eq!(display_address("safnet://search?q=rust%20gtk"), "rust gtk");
        assert_eq!(bar_text("safnet://search?q=rust%20gtk"), "rust gtk");
        assert_eq!(bar_text("safnet://search?q=a&tab=images"), "a");
        assert_eq!(bar_text("safnet://newtab"), "");
        assert_eq!(bar_text("https://a.org/x?y=1"), "https://a.org/x?y=1");
    }

    fn oval(tabs: usize, scroll: f64) -> Layout {
        let o = Outline {
            a: 600.0,
            b: 400.0,
            n: 2.0,
        };
        layout(&o, 1200.0, 800.0, tabs, true, false, 0.0, scroll)
    }

    #[test]
    fn address_is_host_and_path() {
        assert_eq!(
            display_address("https://www.example.com/a/b?q=1#x"),
            "example.com/a/b"
        );
        assert_eq!(display_address("https://duckduckgo.com/"), "duckduckgo.com");
        assert_eq!(display_address("http://a.org"), "a.org");
        assert_eq!(display_address("safnet://newtab"), "");
        assert_eq!(display_address("about:blank"), "");
        assert_eq!(display_address("file:///home/me/x.html"), "/home/me/x.html");
    }

    #[test]
    fn address_drops_userinfo() {
        assert_eq!(
            address_parts("https://paypal.com@evil.example/login"),
            ("evil.example".to_string(), "/login".to_string())
        );
        assert_eq!(
            address_parts("https://u:p@a.org:8080/x?y=@z"),
            ("a.org:8080".to_string(), "/x".to_string())
        );
        assert_eq!(display_address("https://user@a.org/"), "a.org");
    }

    #[test]
    fn long_host_kept_whole_apart_from_the_path() {
        let host = format!("login.bank.com.{}.evil.example", "x".repeat(80));
        let url = format!("https://{host}/{}?q", "p".repeat(300));
        let (h, path) = address_parts(&url);
        assert_eq!(h, host);
        assert_eq!(path, format!("/{}", "p".repeat(300)));
        assert_eq!(
            address_parts("file:///home/me/x.html"),
            (String::new(), "/home/me/x.html".to_string())
        );
        assert_eq!(
            address_parts("safnet://newtab"),
            (String::new(), String::new())
        );
    }

    #[test]
    fn names_cut_to_max() {
        assert_eq!(ellipsize("Gmail", 32), "Gmail");
        let long = "a".repeat(40);
        let cut = ellipsize(&long, 32);
        assert_eq!(cut.chars().count(), 32);
        assert!(cut.ends_with('…'));
        assert_eq!(ellipsize("ééééé", 3), "éé…");
    }

    #[test]
    fn ctrl_h_keeps_the_bar_away_unless_in_use() {
        assert_eq!(rest_tuck(false, false), 0.0);
        assert_eq!(rest_tuck(false, true), 0.0);
        assert_eq!(rest_tuck(true, false), 1.0);
        // Typing an address, finding or a panel brings it back.
        assert_eq!(rest_tuck(true, true), 0.0);
    }

    #[test]
    fn tuck_eases_in_180ms() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.5) > 0.5);
        assert_eq!(tuck_at(0.0, 1.0, 0.0), 0.0);
        assert_eq!(tuck_at(0.0, 1.0, TUCK_MS), 1.0);
        assert_eq!(tuck_at(0.0, 1.0, 10_000.0), 1.0);
        assert_eq!(tuck_at(1.0, 0.0, TUCK_MS), 0.0);
        let mid = tuck_at(1.0, 0.0, 90.0);
        assert!(mid > 0.0 && mid < 0.5, "{mid}");
    }

    #[test]
    fn tucked_matches_layout() {
        let o = Outline::inscribed(1200.0, 800.0);
        let base = layout(&o, 1200.0, 800.0, 4, true, true, 0.0, 0.0);
        for t in [0.0, 0.3, 1.0] {
            let want = layout(&o, 1200.0, 800.0, 4, true, true, t, 0.0);
            let got = tucked(&base, t);
            assert!((got.bar.y - want.bar.y).abs() < 1e-9);
            assert!((got.plus.y - want.plus.y).abs() < 1e-9);
            assert!((got.progress.unwrap().y - want.progress.unwrap().y).abs() < 1e-9);
            for (a, b) in got.beads.iter().zip(&want.beads) {
                assert!((a.y - b.y).abs() < 1e-9 && a.x == b.x);
            }
        }
    }

    #[test]
    fn near_measures_from_the_edge() {
        let r = Rect {
            x: 100.0,
            y: 100.0,
            w: 200.0,
            h: 36.0,
        };
        assert!(near(&r, 150.0, 120.0, NEAR_PX));
        assert!(near(&r, 150.0, 136.0 + 89.0, NEAR_PX));
        assert!(!near(&r, 150.0, 136.0 + 91.0, NEAR_PX));
        assert!(!near(&r, 300.0 + 70.0, 136.0 + 70.0, NEAR_PX));
    }

    #[test]
    fn bar_parts_left_to_right() {
        let bar = Rect {
            x: 100.0,
            y: 500.0,
            w: 400.0,
            h: 36.0,
        };
        let p = bar_parts(bar, 30.0);
        let b = p.badge.unwrap();
        let xs = [p.back.x, p.lock.x, p.address.x, b.x, p.star.x, p.forward.x];
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{p:?}");
        assert!(p.back.x >= bar.x && p.forward.x + p.forward.w <= bar.x + bar.w);
        assert!(p.address.x + p.address.w <= b.x);
        assert!(b.x + b.w <= p.star.x);
        assert!(p.address.w > 200.0);
        let none = bar_parts(bar, 0.0);
        assert!(none.badge.is_none());
        assert!(none.address.w > p.address.w);
        // Too narrow: nothing negative.
        let tiny = bar_parts(Rect { w: 20.0, ..bar }, 30.0);
        assert!(tiny.address.w >= 0.0);
    }

    #[test]
    fn hits_bar_controls_and_beads() {
        let l = oval(5, 0.0);
        let p = bar_parts(l.bar, 30.0);
        let mid = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let at = |(x, y): (f64, f64), hov| hit(&l, &p, 0.0, hov, x, y);
        assert_eq!(at(mid(p.back), None), Some(Hit::Back));
        assert_eq!(at(mid(p.address), None), Some(Hit::Address));
        assert_eq!(at(mid(p.lock), None), Some(Hit::Address));
        assert_eq!(at(mid(p.badge.unwrap()), None), Some(Hit::Badge));
        assert_eq!(at(mid(p.star), None), Some(Hit::Star));
        assert_eq!(at(mid(p.forward), None), Some(Hit::Forward));
        let b2 = l.beads[2];
        assert_eq!(at((b2.x, b2.y), None), Some(Hit::Bead(2)));
        assert_eq!(at((l.plus.x, l.plus.y), None), Some(Hit::Plus));
        // The × only on the hovered bead.
        let c = close_spot(&b2);
        assert_eq!(at(c, Some(2)), Some(Hit::Close(2)));
        assert_ne!(at(c, None), Some(Hit::Close(2)));
        // Between two beads is the row; far away is nothing.
        let gap = (
            (l.beads[0].x + l.beads[1].x) / 2.0,
            l.beads[0].y - BEAD_R + 1.0,
        );
        assert_eq!(at(gap, None), Some(Hit::Row));
        assert_eq!(at((600.0, 100.0), None), None);
    }

    #[test]
    fn bead_at_picks_nearest_shown() {
        let l = oval(40, 0.0);
        let b = l.beads[3];
        assert_eq!(bead_at(&l, 0.0, b.x + 1.0, b.y), Some(3));
        assert_eq!(bead_at(&l, 0.0, b.x, b.y - BEAD_R - 1.0), None);
        // Scrolled out of the row: not hit.
        let (lo, _) = row_span(&l, 0.0);
        let s = 200.0;
        let ls = oval(40, s);
        assert!(ls.beads[0].x < lo - 1.0);
        assert_eq!(bead_at(&ls, s, ls.beads[0].x, ls.beads[0].y), None);
    }

    #[test]
    fn hover_stays_on_the_close_spot() {
        let l = oval(5, 0.0);
        let b = l.beads[2];
        let (cx, cy) = close_spot(&b);
        // The ×'s outer edge lies outside the bead.
        let (ox, oy) = (cx + CLOSE_R * 0.7, cy - CLOSE_R * 0.7);
        assert!((ox - b.x).hypot(oy - b.y) > b.r);
        assert_eq!(bead_at(&l, 0.0, ox, oy), None);
        assert_eq!(hover_at(&l, 0.0, Some(2), ox, oy), Some(2));
        assert_eq!(
            hit(&l, &bar_parts(l.bar, 0.0), 0.0, Some(2), ox, oy),
            Some(Hit::Close(2))
        );
        // Not hovered yet: the outer × area hovers nothing.
        assert_eq!(hover_at(&l, 0.0, None, ox, oy), None);
        // Over a bead: that bead.
        assert_eq!(
            hover_at(&l, 0.0, Some(2), l.beads[1].x, l.beads[1].y),
            Some(1)
        );
        // Away from both: nothing.
        assert_eq!(hover_at(&l, 0.0, Some(2), b.x, b.y - 40.0), None);
        // A stale index is ignored.
        assert_eq!(hover_at(&l, 0.0, Some(9), ox, oy), None);
    }

    #[test]
    fn row_span_is_fixed_while_scrolling() {
        let a = row_span(&oval(40, 0.0), 0.0);
        let b = row_span(&oval(40, 120.0), 120.0);
        assert!((a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6);
        assert!(a.0 < 600.0 && a.1 > 600.0);
        let few = oval(3, 0.0);
        let (lo, hi) = row_span(&few, 0.0);
        assert!((lo - few.beads[0].x).abs() < 1e-6 && (hi - few.plus.x).abs() < 1e-6);
    }

    #[test]
    fn keep_visible_scrolls_just_enough() {
        let l = oval(40, 0.0);
        assert_eq!(keep_visible(&l, 0.0, 0), 0.0);
        let s = keep_visible(&l, 0.0, 39);
        assert!(s > 0.0 && s <= l.bead_scroll_max);
        let ls = oval(40, s);
        let (lo, hi) = row_span(&ls, s);
        assert!(ls.beads[39].x >= lo - 1e-6 && ls.beads[39].x <= hi + 1e-6);
        // Already visible: unchanged.
        assert_eq!(keep_visible(&ls, s, 38), s);
        // Back to the first.
        assert_eq!(keep_visible(&ls, s, 0), 0.0);
        // Few tabs never scroll.
        assert_eq!(keep_visible(&oval(3, 0.0), 0.0, 2), 0.0);
    }

    #[test]
    fn bead_colours() {
        assert_eq!(mix([0, 0, 0], [200, 100, 10], 0.5), [100, 50, 5]);
        let plain = bead_stops(None, false);
        assert_eq!(plain, [[255; 3], [0xe6; 3], [0xbd; 3]]);
        let red = bead_stops(Some([255, 0, 0]), false);
        assert_eq!(red[0], [255; 3]);
        assert_eq!(red[2], mix([0xbd; 3], [255, 0, 0], 0.3));
        let cur = bead_stops(Some([255, 0, 0]), true);
        assert_eq!(cur[2], [0x9f, 0xb8, 0xc9]);
    }

    #[test]
    fn stand_in_page_matches_new_tab_page() {
        let css = include_str!("../../data/newtab.css");
        let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        assert!(css.contains(&format!("background: {}", hex(COVER_LIGHT))));
        assert!(css.contains(&format!("background: {}", hex(COVER_DARK))));
        assert_eq!(
            cover_colour(false),
            [248.0 / 255.0, 248.0 / 255.0, 246.0 / 255.0, 1.0]
        );
        assert_eq!(cover_colour(true)[3], 1.0);
    }

    #[test]
    fn badge_on_every_page() {
        assert_eq!(badge(12, false), Badge::Count(12));
        // A site was refused the microphone: the dot says so.
        assert_eq!(badge(0, true), Badge::Mic(0));
        // ... without hiding the number blocked.
        assert_eq!(badge(3, true), Badge::Mic(3));
        assert_eq!(badge_label(Badge::Mic(0)), "mic");
        assert_eq!(badge_label(Badge::Mic(3)), "mic \u{b7} 3");
        assert_eq!(badge_label(Badge::Count(12)), "12");
        assert_eq!(badge_label(Badge::Quiet), "");
        // The dot's panel has Search engine… and Blocked sites…, so it shows
        // on every page (new tab, search, file), not only web pages.
        assert_eq!(badge(0, false), Badge::Quiet);
    }

    #[test]
    fn tones_and_colours() {
        assert_eq!(tone(false, false), Tone::Light);
        assert_eq!(tone(true, false), Tone::Dark);
        assert_eq!(tone(false, true), Tone::Private);
        assert_eq!(tone(true, true), Tone::Private);
        assert!(is_dark(true, None));
        assert!(is_dark(false, Some("dark")));
        assert!(!is_dark(false, Some("light")));
        assert!(!is_dark(false, None));
        assert_eq!(glass(Tone::Light), [1.0, 1.0, 1.0, 0.72]);
        assert_eq!(glass(Tone::Private)[3], 0.80);
        // Dark text on light glass, light text on dark.
        assert!(ink(Tone::Light)[0] < 0.5);
        assert!(ink(Tone::Dark)[0] > 0.5 && ink(Tone::Private)[0] > 0.5);
    }
}
