//! The glass bar, tab beads, hover names and the popups above the bar,
//! drawn over the page in the window's Overlay.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use webkit6::prelude::*;

use crate::keys::Action;
use crate::outline::{self, Circle, Layout, Outline, Rect};
use crate::panels::{self, PanelAction};
use crate::window::BrowserWindow;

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
    if url.starts_with("safnet://") || url == "about:blank" {
        return String::new();
    }
    let Some((_, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    rest.trim_end_matches('/').to_string()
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
    /// Grey dot: a web page with nothing blocked (opens the same panel).
    Quiet,
}

pub fn badge(url: &str, blocked: usize) -> Badge {
    if blocked > 0 {
        Badge::Count(blocked)
    } else if url.starts_with("https://") || url.starts_with("http://") {
        Badge::Quiet
    } else {
        Badge::None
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

// ---- GTK ----

/// Blur radius of the page behind the glass.
const BLUR: f64 = 14.0;
const SUGGESTIONS: usize = 6;
const FIND_MAX: u32 = 1000;
const BAR_TEXT_PX: f64 = 13.0;
const NAME_PX: f64 = 11.0;
const GREEN: [f32; 4] = [
    0x66 as f32 / 255.0,
    0xaa as f32 / 255.0,
    0x99 as f32 / 255.0,
    1.0,
];
const LOCK_GREEN: [f32; 4] = [
    0x8b as f32 / 255.0,
    0xb6 as f32 / 255.0,
    0x8b as f32 / 255.0,
    1.0,
];
const STAR_ON: [f32; 4] = [0.80, 0.63, 0.15, 1.0];
/// Seconds per turn of a loading bead's shimmer.
const SHIMMER_S: f64 = 1.2;

const CSS: &str = "
.safnet-panel { padding: 8px; }
.safnet-panel label { color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-panel label { color: #eee; }
.safnet-panel .heading { font-weight: bold; padding: 2px 10px 4px; }
.safnet-panel .dim { opacity: 0.6; font-size: 11px; }
.safnet-panel .row { padding: 1px 10px; }
.safnet-panel separator { margin: 4px 6px; background: alpha(#888, 0.3); }
.safnet-panel button { background: none; border: none; box-shadow: none; outline: none;
  padding: 4px 10px; border-radius: 10px; min-height: 0; }
.safnet-panel button:hover, .safnet-panel button:focus-visible, .safnet-panel button.selected
  { background: alpha(#000, 0.07); }
.safnet-chrome.dark .safnet-panel button:hover, .safnet-chrome.dark .safnet-panel button:focus-visible,
.safnet-chrome.dark .safnet-panel button.selected { background: alpha(#fff, 0.12); }
.safnet-panel button.destructive label { color: #c0392b; }
.safnet-panel entry { margin: 4px 6px; background: alpha(#000, 0.05); border: none;
  box-shadow: none; outline: none; border-radius: 10px; color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-panel entry { background: alpha(#fff, 0.08); color: #eee; }
.safnet-panel entry.error { box-shadow: inset 0 0 0 1px #c0392b; }
.safnet-field { background: none; color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-field { color: #eee; }
";

fn rgba(c: [f32; 4]) -> gdk::RGBA {
    gdk::RGBA::new(c[0], c[1], c[2], c[3])
}

fn rgb8(c: [u8; 3]) -> gdk::RGBA {
    gdk::RGBA::new(
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
        1.0,
    )
}

fn with_alpha(c: [f32; 4], a: f32) -> gdk::RGBA {
    rgba([c[0], c[1], c[2], a])
}

fn grect(r: &Rect) -> graphene::Rect {
    graphene::Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
}

fn rounded(r: &Rect, radius: f64) -> gsk::RoundedRect {
    gsk::RoundedRect::from_rect(grect(r), radius as f32)
}

fn circle_rect(c: &Circle) -> Rect {
    Rect {
        x: c.x - c.r,
        y: c.y - c.r,
        w: 2.0 * c.r,
        h: 2.0 * c.r,
    }
}

fn point(x: f64, y: f64) -> graphene::Point {
    graphene::Point::new(x as f32, y as f32)
}

/// A polyline through `pts`.
fn polyline(pts: &[(f64, f64)]) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 {
            b.move_to(x as f32, y as f32);
        } else {
            b.line_to(x as f32, y as f32);
        }
    }
    b.to_path()
}

/// Points on an arc round (`cx`, `cy`), angles in radians (y down).
fn arc(cx: f64, cy: f64, r: f64, from: f64, to: f64) -> Vec<(f64, f64)> {
    let n = 24;
    (0..=n)
        .map(|i| {
            let a = from + (to - from) * f64::from(i) / f64::from(n);
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

#[derive(Clone, Default)]
struct BeadInfo {
    name: String,
    colour: Option<[u8; 3]>,
    loading: bool,
}

/// What the chrome shows, gathered from the window on refresh.
#[derive(Clone, Default)]
struct Info {
    tabs: Vec<BeadInfo>,
    current: Option<usize>,
    url: String,
    back: bool,
    forward: bool,
    blocked: usize,
    bookmarked: bool,
    private: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Mode {
    #[default]
    View,
    Edit,
    Find,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Popup {
    #[default]
    None,
    Suggest,
    Blocked,
    Search,
    Confirm,
}

#[derive(Clone, Copy, PartialEq)]
struct Key {
    w: f64,
    h: f64,
    o: Outline,
    tabs: usize,
    shown: bool,
    downloading: bool,
    scroll: f64,
}

#[derive(Default)]
struct State {
    info: Info,
    outline: Option<Outline>,
    /// The layout at tuck 0, and what it was computed for.
    cache: Option<(Key, Layout)>,
    scroll: f64,
    tuck: f64,
    /// Tuck animation: from, to, start (monotonic µs).
    anim: Option<(f64, f64, i64)>,
    hovered: Option<usize>,
    /// The last pointer position over the window, in chrome coordinates.
    pointer: Option<(f64, f64)>,
    mode: Mode,
    popup: Popup,
    popup_rect: Option<Rect>,
    suggestions: Vec<(String, String)>,
    sel: Option<usize>,
    /// Matches found by the find field.
    found: Option<u32>,
    badge_w: f64,
    dark: bool,
    beads_hidden: bool,
    download: Option<f64>,
    /// The current tab whose bead was last scrolled into view.
    followed: Option<usize>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Chrome {
        pub(super) win: RefCell<Weak<BrowserWindow>>,
        pub(super) st: RefCell<State>,
        pub(super) text: OnceCell<gtk::Text>,
        pub(super) popup: RefCell<Option<gtk::Widget>>,
        pub(super) paintable: OnceCell<gtk::WidgetPaintable>,
        pub(super) tick: RefCell<Option<gtk::TickCallbackId>>,
        pub(super) finder: RefCell<Option<(webkit6::FindController, Vec<glib::SignalHandlerId>)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Chrome {
        const NAME: &'static str = "SafnetChrome";
        type Type = super::Chrome;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Chrome {
        fn dispose(&self) {
            if let Some(t) = self.text.get() {
                t.unparent();
            }
            if let Some(p) = self.popup.take() {
                p.unparent();
            }
            if let Some(p) = self.paintable.get() {
                p.set_widget(gtk::Widget::NONE);
            }
        }
    }

    impl WidgetImpl for Chrome {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.obj().allocate(f64::from(width), f64::from(height));
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }

        fn contains(&self, x: f64, y: f64) -> bool {
            self.obj().hit_at(x, y).is_some()
        }
    }
}

glib::wrapper! {
    /// The bar, beads and panels, laid over the page; only its controls take input.
    pub struct Chrome(ObjectSubclass<imp::Chrome>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Chrome {
    /// Chrome over `stack`, whose picture it blurs behind the glass.
    pub fn new(stack: &gtk::Stack) -> Chrome {
        let c: Chrome = glib::Object::new();
        c.add_css_class("safnet-chrome");
        let p = gtk::WidgetPaintable::new(Some(stack));
        let weak = c.downgrade();
        p.connect_invalidate_contents(move |_| {
            if let Some(c) = weak.upgrade() {
                c.queue_draw();
            }
        });
        let _ = c.imp().paintable.set(p);
        let text = gtk::Text::new();
        text.add_css_class("safnet-field");
        text.set_visible(false);
        text.set_parent(&c);
        let _ = c.imp().text.set(text);
        c.connect_input();
        c
    }

    /// Ties the chrome to its window: pointer, click-away, theme, prefs.
    pub fn attach(&self, w: &Rc<BrowserWindow>) {
        *self.imp().win.borrow_mut() = Rc::downgrade(w);
        install_css();
        self.st().beads_hidden = w.main_store().pref("beads_hidden").as_deref() == Some("1");

        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        let win = w.window.clone();
        motion.connect_motion(move |_, x, y| {
            if let Some(c) = me.upgrade()
                && let Some(p) = win.compute_point(&c, &point(x, y))
            {
                c.pointer(f64::from(p.x()), f64::from(p.y()));
            }
        });
        let me = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(c) = me.upgrade() {
                c.set_hovered(None);
            }
        });
        w.window.add_controller(motion);

        let away = gtk::GestureClick::new();
        away.set_button(0);
        away.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        let win = w.window.clone();
        away.connect_pressed(move |_, _, x, y| {
            if let Some(c) = me.upgrade()
                && let Some(p) = win.compute_point(&c, &point(x, y))
            {
                c.pressed_anywhere(f64::from(p.x()), f64::from(p.y()));
            }
        });
        w.window.add_controller(away);

        self.watch_theme();
        self.debug_panel();
        self.refresh();
    }

    fn st(&self) -> std::cell::RefMut<'_, State> {
        self.imp().st.borrow_mut()
    }

    fn win(&self) -> Option<Rc<BrowserWindow>> {
        self.imp().win.borrow().upgrade()
    }

    fn text(&self) -> &gtk::Text {
        self.imp().text.get().expect("text made in new")
    }

    /// Uses the drop's real outline (from meniscus) instead of the inscribed circle.
    pub fn set_outline(&self, o: Outline) {
        self.st().outline = Some(o);
        self.queue_allocate();
        self.queue_draw();
    }

    /// Download progress 0..1 for the progress bead; None hides it.
    pub fn set_download(&self, fraction: Option<f64>) {
        self.st().download = fraction;
        self.queue_allocate();
        self.queue_draw();
    }

    /// Redraws from the window's state (tabs, page, blocked count, bookmark).
    pub fn refresh(&self) {
        let Some(w) = self.win() else { return };
        let info = gather(&w);
        let switched = {
            let mut st = self.st();
            let switched = st.info.current != info.current;
            st.info = info;
            switched
        };
        if switched && self.st().mode != Mode::View {
            self.leave(false);
        }
        self.measure_badge();
        self.update_tone_class();
        self.follow_current();
        self.ensure_tick();
        self.queue_allocate();
        self.queue_draw();
    }

    /// The layout at tuck 0 for the current size, cached.
    fn base_layout(&self) -> Option<Layout> {
        let (w, h) = (f64::from(self.width()), f64::from(self.height()));
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let mut st = self.st();
        let key = Key {
            w,
            h,
            o: st.outline.unwrap_or(Outline::inscribed(w, h)),
            tabs: st.info.tabs.len(),
            shown: !st.beads_hidden,
            downloading: st.download.is_some(),
            scroll: st.scroll,
        };
        if let Some((k, l)) = &st.cache
            && *k == key
        {
            return Some(l.clone());
        }
        let l = outline::layout(
            &key.o,
            w,
            h,
            key.tabs,
            key.shown,
            key.downloading,
            0.0,
            key.scroll,
        );
        st.scroll = st.scroll.min(l.bead_scroll_max);
        st.cache = Some((key, l.clone()));
        Some(l)
    }

    fn layout_now(&self) -> Option<Layout> {
        let l = self.base_layout()?;
        let tuck = self.imp().st.borrow().tuck;
        Some(if tuck > 0.0 { tucked(&l, tuck) } else { l })
    }

    /// Scrolls the bead row to the current tab's bead when the current tab changed.
    fn follow_current(&self) {
        let Some(l) = self.base_layout() else { return };
        let mut st = self.st();
        if st.followed == st.info.current {
            return;
        }
        st.followed = st.info.current;
        if let Some(i) = st.info.current {
            st.scroll = keep_visible(&l, st.scroll, i);
        }
    }

    fn hit_at(&self, x: f64, y: f64) -> Option<Hit> {
        let l = self.layout_now()?;
        let st = self.imp().st.borrow();
        if st.tuck > 0.5 {
            return None;
        }
        hit(
            &l,
            &bar_parts(l.bar, st.badge_w),
            st.scroll,
            st.hovered,
            x,
            y,
        )
    }

    fn connect_input(&self) {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let me = self.downgrade();
        click.connect_released(move |g, _, x, y| {
            if let Some(c) = me.upgrade() {
                c.clicked(g.current_button(), x, y);
            }
        });
        self.add_controller(click);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let me = self.downgrade();
        wheel.connect_scroll(move |ctl, dx, dy| {
            let Some(c) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let step = if ctl.unit() == gdk::ScrollUnit::Wheel {
                30.0
            } else {
                1.0
            };
            let over = c.imp().st.borrow().pointer;
            match over.and_then(|(x, y)| c.hit_at(x, y)) {
                Some(Hit::Bead(_) | Hit::Close(_) | Hit::Plus | Hit::Progress | Hit::Row) => {
                    c.scroll_row((dx + dy) * step);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.add_controller(wheel);

        let text = self.text();
        let me = self.downgrade();
        text.connect_changed(move |_| {
            if let Some(c) = me.upgrade() {
                c.text_changed();
            }
        });
        let me = self.downgrade();
        text.connect_activate(move |_| {
            if let Some(c) = me.upgrade() {
                c.enter(false);
            }
        });
        let keys = gtk::EventControllerKey::new();
        // Before GtkText's own bindings see the arrows.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(c) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::Up | gdk::Key::Down => {
                    c.pick_step(key == gdk::Key::Down);
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter if shift => {
                    c.enter(true);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        text.add_controller(keys);
    }

    fn clicked(&self, button: u32, x: f64, y: f64) {
        let (Some(hit), Some(w)) = (self.hit_at(x, y), self.win()) else {
            return;
        };
        let tab = |i: usize| w.tabs.borrow().list().get(i).map(|t| t.id);
        match (hit, button) {
            (Hit::Bead(i), 2) | (Hit::Close(i), 1) => {
                if let Some(id) = tab(i) {
                    self.set_hovered(None);
                    w.close_tab(id);
                }
            }
            (Hit::Bead(i), 1) => {
                if let Some(id) = tab(i) {
                    w.switch_tab(id);
                }
            }
            (Hit::Plus, 1) => w.act(Action::NewTab),
            (Hit::Back, 1) => w.act(Action::Back),
            (Hit::Forward, 1) => w.act(Action::Forward),
            (Hit::Star, 1) => w.act(Action::Bookmark),
            (Hit::Address, 1) => {
                if self.imp().st.borrow().mode == Mode::View {
                    self.edit();
                }
            }
            (Hit::Badge, 1) if self.imp().st.borrow().mode != Mode::Find => {
                if self.imp().st.borrow().popup == Popup::Blocked {
                    self.close_popup();
                } else {
                    self.open_blocked();
                }
            }
            _ => {}
        }
    }

    /// A press anywhere in the window: closes popups and editing when it's elsewhere.
    fn pressed_anywhere(&self, x: f64, y: f64) {
        let Some(l) = self.layout_now() else { return };
        let (popup, rect, mode) = {
            let st = self.imp().st.borrow();
            (st.popup, st.popup_rect, st.mode)
        };
        let inside = |r: &Rect| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
        if inside(&l.bar) || rect.as_ref().is_some_and(inside) {
            return;
        }
        if popup != Popup::None && popup != Popup::Suggest {
            self.close_popup();
        }
        if mode != Mode::View {
            self.leave(false);
        }
    }

    fn pointer(&self, x: f64, y: f64) {
        self.st().pointer = Some((x, y));
        let Some(base) = self.base_layout() else {
            return;
        };
        let tuck = self.imp().st.borrow().tuck;
        if tuck > 0.0 && near(&base.bar, x, y, NEAR_PX) {
            self.untuck();
        }
        let s = self.imp().st.borrow().scroll;
        self.set_hovered(if tuck == 0.0 {
            bead_at(&base, s, x, y)
        } else {
            None
        });
    }

    fn set_hovered(&self, h: Option<usize>) {
        let changed = {
            let mut st = self.st();
            std::mem::replace(&mut st.hovered, h) != h
        };
        if changed {
            self.queue_draw();
        }
    }

    fn scroll_row(&self, by: f64) {
        let Some(l) = self.base_layout() else { return };
        {
            let mut st = self.st();
            st.scroll = (st.scroll + by).clamp(0.0, l.bead_scroll_max);
            st.hovered = None;
        }
        self.queue_allocate();
        self.queue_draw();
    }

    /// Ctrl+H: hides or shows the beads, remembered.
    pub fn toggle_beads(&self) {
        let hidden = {
            let mut st = self.st();
            st.beads_hidden = !st.beads_hidden;
            st.hovered = None;
            st.followed = None;
            st.beads_hidden
        };
        if let Some(w) = self.win()
            && let Err(e) = w
                .main_store()
                .set_pref("beads_hidden", if hidden { "1" } else { "0" })
        {
            eprintln!("safnet: saving beads_hidden: {e}");
        }
        self.queue_allocate();
        self.queue_draw();
    }

    /// The page scrolled: down tucks the bar away, up brings it back.
    pub fn scrolled(&self, down: bool) {
        let idle = {
            let st = self.imp().st.borrow();
            st.mode == Mode::View && st.popup == Popup::None
        };
        if !down {
            self.untuck();
        } else if idle {
            self.tuck_to(1.0);
        }
    }

    /// Brings the bar back (pointer near, Ctrl+L, page load).
    pub fn untuck(&self) {
        self.tuck_to(0.0);
    }

    fn tuck_to(&self, to: f64) {
        {
            let mut st = self.st();
            let target = st.anim.map_or(st.tuck, |a| a.1);
            if target == to {
                return;
            }
            st.anim = Some((st.tuck, to, glib::monotonic_time()));
            st.hovered = None;
        }
        self.ensure_tick();
    }

    /// Ticks while the bar moves or a tab loads (its bead shimmers).
    fn ensure_tick(&self) {
        let need = {
            let st = self.imp().st.borrow();
            st.anim.is_some() || (!st.beads_hidden && st.info.tabs.iter().any(|t| t.loading))
        };
        let mut tick = self.imp().tick.borrow_mut();
        if need && tick.is_none() {
            *tick = Some(self.add_tick_callback(|c, clock| c.tick(clock.frame_time())));
        }
    }

    fn tick(&self, now: i64) -> glib::ControlFlow {
        let go_on = {
            let mut st = self.st();
            if let Some((from, to, start)) = st.anim {
                let ms = (now - start) as f64 / 1000.0;
                st.tuck = tuck_at(from, to, ms);
                if ms >= TUCK_MS {
                    st.tuck = to;
                    st.anim = None;
                }
            }
            st.anim.is_some() || (!st.beads_hidden && st.info.tabs.iter().any(|t| t.loading))
        };
        self.queue_allocate();
        self.queue_draw();
        if go_on {
            glib::ControlFlow::Continue
        } else {
            self.imp().tick.borrow_mut().take();
            glib::ControlFlow::Break
        }
    }

    // -- address and find field --

    /// Ctrl+L / click on the address: edit it, with suggestions.
    pub fn edit(&self) {
        self.stop_find();
        self.close_popup();
        self.st().mode = Mode::View;
        let url = self.imp().st.borrow().info.url.clone();
        let text = self.text();
        text.set_placeholder_text(Some("Search or type a URL"));
        text.set_text(if url.starts_with("safnet://") {
            ""
        } else {
            &url
        });
        {
            let mut st = self.st();
            st.mode = Mode::Edit;
            st.sel = None;
            st.suggestions.clear();
        }
        self.untuck();
        self.show_text();
    }

    /// Ctrl+F: the field finds in the page.
    pub fn find(&self) {
        self.close_popup();
        self.stop_find();
        self.st().mode = Mode::View;
        let text = self.text();
        text.set_placeholder_text(Some("Find in page"));
        text.set_text("");
        self.st().mode = Mode::Find;
        self.start_find();
        self.untuck();
        self.show_text();
    }

    fn show_text(&self) {
        let text = self.text();
        text.set_visible(true);
        text.grab_focus();
        text.select_region(0, -1);
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    /// Back to showing the address; `focus_page` gives the page the keyboard.
    fn leave(&self, focus_page: bool) {
        self.stop_find();
        let had_suggest = {
            let mut st = self.st();
            st.mode = Mode::View;
            st.suggestions.clear();
            st.popup == Popup::Suggest
        };
        if had_suggest {
            self.close_popup();
        }
        self.text().set_visible(false);
        if focus_page && let Some(w) = self.win() {
            w.focus_page();
        }
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    fn text_changed(&self) {
        let mode = self.imp().st.borrow().mode;
        let typed = self.text().text().to_string();
        match mode {
            Mode::Edit => {
                let items = self
                    .win()
                    .map(|w| w.main_store().suggest(typed.trim(), SUGGESTIONS))
                    .unwrap_or_default();
                {
                    let mut st = self.st();
                    st.suggestions = items;
                    st.sel = None;
                }
                self.show_suggestions();
            }
            Mode::Find => {
                if let Some((fc, _)) = self.imp().finder.borrow().as_ref() {
                    if typed.is_empty() {
                        fc.search_finish();
                    } else {
                        let opts = webkit6::FindOptions::CASE_INSENSITIVE
                            | webkit6::FindOptions::WRAP_AROUND;
                        fc.search(&typed, opts.bits(), FIND_MAX);
                    }
                }
                if typed.is_empty() {
                    self.set_found(None);
                }
            }
            Mode::View => {}
        }
    }

    fn show_suggestions(&self) {
        let (items, sel) = {
            let st = self.imp().st.borrow();
            (st.suggestions.clone(), st.sel)
        };
        if items.is_empty() {
            if self.imp().st.borrow().popup == Popup::Suggest {
                self.close_popup();
            }
            return;
        }
        let me = self.downgrade();
        let pick = Rc::new(move |url: String| {
            if let Some(c) = me.upgrade()
                && let Some(w) = c.win()
            {
                w.load(&url);
                c.leave(true);
            }
        });
        self.show_popup(Popup::Suggest, panels::suggestions(&items, sel, pick));
    }

    fn pick_step(&self, down: bool) {
        {
            let mut st = self.st();
            if st.mode != Mode::Edit {
                return;
            }
            st.sel = panels::step(st.sel, st.suggestions.len(), down);
        }
        self.show_suggestions();
    }

    /// Enter in the field: load, or next (previous with Shift) match.
    fn enter(&self, shift: bool) {
        let mode = self.imp().st.borrow().mode;
        match mode {
            Mode::Edit => {
                let picked = {
                    let st = self.imp().st.borrow();
                    st.sel
                        .and_then(|i| st.suggestions.get(i))
                        .map(|s| s.0.clone())
                };
                let typed = picked.unwrap_or_else(|| self.text().text().to_string());
                if let Some(w) = self.win()
                    && !typed.trim().is_empty()
                {
                    w.load(&typed);
                }
                self.leave(true);
            }
            Mode::Find => {
                if let Some((fc, _)) = self.imp().finder.borrow().as_ref() {
                    if shift {
                        fc.search_previous();
                    } else {
                        fc.search_next();
                    }
                }
            }
            Mode::View => {}
        }
    }

    fn start_find(&self) {
        let Some(fc) = self
            .win()
            .and_then(|w| w.current_web())
            .and_then(|v| v.find_controller())
        else {
            return;
        };
        let me = self.downgrade();
        let found = fc.connect_found_text(move |_, n| {
            if let Some(c) = me.upgrade() {
                c.set_found(Some(n));
            }
        });
        let me = self.downgrade();
        let failed = fc.connect_failed_to_find_text(move |_| {
            if let Some(c) = me.upgrade() {
                c.set_found(Some(0));
            }
        });
        *self.imp().finder.borrow_mut() = Some((fc, vec![found, failed]));
    }

    fn stop_find(&self) {
        if let Some((fc, ids)) = self.imp().finder.take() {
            fc.search_finish();
            for id in ids {
                fc.disconnect(id);
            }
        }
        self.st().found = None;
    }

    fn set_found(&self, n: Option<u32>) {
        self.st().found = n;
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    // -- popups --

    fn show_popup(&self, kind: Popup, widget: gtk::Widget) {
        if let Some(old) = self.imp().popup.take() {
            old.unparent();
        }
        widget.set_parent(self);
        *self.imp().popup.borrow_mut() = Some(widget.clone());
        self.st().popup = kind;
        if kind == Popup::Confirm {
            widget.child_focus(gtk::DirectionType::TabForward);
        }
        self.untuck();
        self.queue_allocate();
        self.queue_draw();
    }

    fn close_popup(&self) {
        if let Some(old) = self.imp().popup.take() {
            old.unparent();
        }
        {
            let mut st = self.st();
            st.popup = Popup::None;
            st.popup_rect = None;
        }
        self.queue_allocate();
        self.queue_draw();
    }

    fn on_action(&self) -> panels::OnAction {
        let me = self.downgrade();
        Rc::new(move |a| {
            if let Some(c) = me.upgrade() {
                c.panel_action(a);
            }
        })
    }

    fn open_blocked(&self) {
        let Some(w) = self.win() else { return };
        let site = w.current_site();
        let allowed = w.allowed_sites().contains(&site);
        let kept = w.main_store().kept().contains(&site);
        let actions = panels::blocked_actions(&site, allowed, kept, w.private);
        let widget = panels::blocked(&w.blocked(), actions, self.on_action());
        self.show_popup(Popup::Blocked, widget);
    }

    fn open_search(&self) {
        let Some(w) = self.win() else { return };
        let pref = w.main_store().pref("search");
        self.show_popup(
            Popup::Search,
            panels::search(pref.as_deref(), self.on_action()),
        );
    }

    /// Ctrl+Shift+Delete and "Forget everything…": asks first.
    pub fn confirm_forget(&self) {
        self.show_popup(Popup::Confirm, panels::confirm(self.on_action()));
    }

    fn panel_action(&self, a: PanelAction) {
        let Some(w) = self.win() else { return };
        let site = w.current_site();
        match a {
            PanelAction::Allow(on) => {
                w.set_allowed(&site, on);
                self.close_popup();
            }
            PanelAction::Keep(on) => {
                w.set_kept(&site, on);
                self.open_blocked();
            }
            PanelAction::SearchMenu => self.open_search(),
            PanelAction::Search(pref) => {
                if let Err(e) = w.main_store().set_pref("search", &pref) {
                    eprintln!("safnet: saving search: {e}");
                }
                self.close_popup();
            }
            PanelAction::Forget => self.confirm_forget(),
            PanelAction::ForgetNow => {
                w.forget_everything();
                self.close_popup();
            }
            PanelAction::Cancel => self.close_popup(),
        }
    }

    /// Esc: closes a panel, else leaves the field. True when it did something.
    pub fn escape(&self) -> bool {
        let (popup, mode) = {
            let st = self.imp().st.borrow();
            (st.popup, st.mode)
        };
        if popup != Popup::None && popup != Popup::Suggest {
            self.close_popup();
            true
        } else if mode != Mode::View {
            self.leave(true);
            true
        } else {
            false
        }
    }

    // -- theme --

    fn watch_theme(&self) {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        self.theme_changed(&settings);
        for prop in [
            "gtk-application-prefer-dark-theme",
            "gtk-interface-color-scheme",
        ] {
            if settings.find_property(prop).is_some() {
                let me = self.downgrade();
                settings.connect_notify_local(Some(prop), move |s, _| {
                    if let Some(c) = me.upgrade() {
                        c.theme_changed(s);
                    }
                });
            }
        }
    }

    fn theme_changed(&self, s: &gtk::Settings) {
        let scheme = s.find_property("gtk-interface-color-scheme").and_then(|_| {
            let v = s.property_value("gtk-interface-color-scheme");
            glib::EnumValue::from_value(&v).map(|(_, e)| e.nick().to_string())
        });
        let dark = is_dark(s.is_gtk_application_prefer_dark_theme(), scheme.as_deref());
        self.st().dark = dark;
        self.queue_draw();
        self.update_tone_class();
    }

    fn tone(&self) -> Tone {
        let st = self.imp().st.borrow();
        tone(st.dark, st.info.private)
    }

    fn update_tone_class(&self) {
        if self.tone() == Tone::Light {
            self.remove_css_class("dark");
        } else {
            self.add_css_class("dark");
        }
    }

    /// SAFNET_DEBUG_PANEL=blocked|search|confirm|hover|edit opens that after 4 s (for screenshots).
    fn debug_panel(&self) {
        let Ok(what) = std::env::var("SAFNET_DEBUG_PANEL") else {
            return;
        };
        let me = self.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || {
            let Some(c) = me.upgrade() else { return };
            match what.as_str() {
                "blocked" => c.open_blocked(),
                "search" => c.open_search(),
                "confirm" => c.confirm_forget(),
                "edit" => c.edit(),
                "hover" => {
                    let cur = c.imp().st.borrow().info.current;
                    c.set_hovered(cur);
                }
                _ => {}
            }
        });
    }

    // -- layout and drawing --

    fn text_layout(&self, text: &str, px: f64, width: Option<f64>) -> pango::Layout {
        let l = self.create_pango_layout(Some(text));
        let mut fd = l.context().font_description().unwrap_or_default();
        fd.set_absolute_size(px * f64::from(pango::SCALE));
        l.set_font_description(Some(&fd));
        if let Some(w) = width {
            l.set_width((w.max(0.0) * f64::from(pango::SCALE)) as i32);
            l.set_ellipsize(pango::EllipsizeMode::End);
        }
        l
    }

    /// The badge's text: the find count while finding, else the blocked count.
    fn badge_text(&self) -> Option<(String, Badge)> {
        let st = self.imp().st.borrow();
        match st.mode {
            Mode::Find => st.found.map(|n| {
                let t = match n {
                    0 => "No matches".to_string(),
                    1 => "1 match".to_string(),
                    n if n >= FIND_MAX => format!("{FIND_MAX}+ matches"),
                    n => format!("{n} matches"),
                };
                (t, Badge::None)
            }),
            _ => match badge(&st.info.url, st.info.blocked) {
                Badge::None => None,
                Badge::Count(n) => Some((n.to_string(), Badge::Count(n))),
                Badge::Quiet => Some((String::new(), Badge::Quiet)),
            },
        }
    }

    fn measure_badge(&self) {
        let w = match self.badge_text() {
            None => 0.0,
            Some((t, Badge::None)) => f64::from(self.text_layout(&t, 12.0, None).pixel_size().0),
            Some((t, _)) if t.is_empty() => 8.0,
            Some((t, _)) => 11.0 + f64::from(self.text_layout(&t, 12.0, None).pixel_size().0),
        };
        self.st().badge_w = w;
    }

    fn allocate(&self, w: f64, h: f64) {
        self.follow_current();
        let Some(l) = self.layout_now() else { return };
        let Some(home) = self.base_layout() else {
            return;
        };
        let (mode, badge_w) = {
            let st = self.imp().st.borrow();
            (st.mode, st.badge_w)
        };
        let text = self.text();
        if mode != Mode::View {
            let a = bar_parts(l.bar, badge_w).address;
            let (_, nat, _, _) = text.measure(gtk::Orientation::Vertical, -1);
            let th = f64::from(nat);
            text.size_allocate(
                &gtk::Allocation::new(
                    a.x.round() as i32,
                    (a.y + (a.h - th) / 2.0).round() as i32,
                    a.w.max(1.0) as i32,
                    nat,
                ),
                -1,
            );
        }
        let popup = self.imp().popup.borrow().clone();
        let rect = popup.map(|p| {
            let pw = home.bar.w.max(300.0).min(w - 16.0).max(1.0);
            let x = (home.bar.x + home.bar.w / 2.0 - pw / 2.0).clamp(8.0, (w - pw - 8.0).max(8.0));
            let (_, nat, _, _) = p.measure(gtk::Orientation::Vertical, pw as i32);
            let bottom = home.bar.y - 10.0;
            let y = (bottom - f64::from(nat)).max(8.0);
            let r = Rect {
                x,
                y,
                w: pw,
                h: (bottom - y).max(1.0),
            };
            p.size_allocate(
                &gtk::Allocation::new(r.x as i32, r.y as i32, r.w as i32, r.h as i32),
                -1,
            );
            r
        });
        let _ = h;
        self.st().popup_rect = rect;
    }

    /// Glass: the page blurred behind a translucent fill, a thin edge and a top highlight.
    fn glass(&self, s: &gtk::Snapshot, r: &Rect, radius: f64, tone: Tone) {
        let rr = rounded(r, radius);
        s.append_outset_shadow(
            &rr,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.10),
            0.0,
            2.0,
            0.0,
            8.0,
        );
        s.push_rounded_clip(&rr);
        if let Some(p) = self.imp().paintable.get() {
            s.push_blur(BLUR);
            p.snapshot(s, f64::from(self.width()), f64::from(self.height()));
            s.pop();
        }
        s.append_color(&rgba(glass(tone)), &grect(r));
        s.pop();
        let edge = if tone == Tone::Light {
            gdk::RGBA::new(0.0, 0.0, 0.0, 0.08)
        } else {
            gdk::RGBA::new(1.0, 1.0, 1.0, 0.10)
        };
        s.append_border(&rr, &[1.0; 4], &[edge; 4]);
        let shine = if tone == Tone::Light { 0.9 } else { 0.18 };
        s.append_inset_shadow(
            &rr,
            &gdk::RGBA::new(1.0, 1.0, 1.0, shine),
            0.0,
            1.0,
            0.0,
            0.0,
        );
    }

    fn label_at(&self, s: &gtk::Snapshot, l: &pango::Layout, x: f64, cy: f64, c: &gdk::RGBA) {
        let (_, h) = l.pixel_size();
        s.save();
        s.translate(&point(x.round(), (cy - f64::from(h) / 2.0).round()));
        s.append_layout(l, c);
        s.restore();
    }

    fn glyph(&self, s: &gtk::Snapshot, text: &str, px: f64, slot: &Rect, c: &gdk::RGBA) {
        let l = self.text_layout(text, px, None);
        let w = f64::from(l.pixel_size().0);
        self.label_at(s, &l, slot.x + (slot.w - w) / 2.0, slot.y + slot.h / 2.0, c);
    }

    fn draw(&self, s: &gtk::Snapshot) {
        let Some(l) = self.layout_now() else { return };
        let tone = self.tone();
        let (tuck, info, mode, badge_w, hovered, scroll) = {
            let st = self.imp().st.borrow();
            (
                st.tuck,
                st.info.clone(),
                st.mode,
                st.badge_w,
                st.hovered,
                st.scroll,
            )
        };
        if tuck < 1.0 {
            if tuck > 0.0 {
                s.push_opacity(1.0 - tuck);
            }
            self.draw_bar(s, &l, tone, &info, mode, badge_w);
            self.draw_beads(s, &l, &info, hovered, scroll);
            if tuck > 0.0 {
                s.pop();
            }
        }
        if tuck == 0.0
            && let Some(i) = hovered
            && let (Some(c), Some(t)) = (l.beads.get(i), info.tabs.get(i))
        {
            self.draw_name(s, c, &t.name, tone);
        }
        if let Some(p) = self.imp().popup.borrow().as_ref()
            && let Some(r) = self.imp().st.borrow().popup_rect
        {
            self.glass(s, &r, 14.0, tone);
            self.snapshot_child(p, s);
        }
        let text = self.text();
        if text.is_visible() {
            self.snapshot_child(text, s);
        }
    }

    fn draw_bar(
        &self,
        s: &gtk::Snapshot,
        l: &Layout,
        tone: Tone,
        info: &Info,
        mode: Mode,
        badge_w: f64,
    ) {
        if l.bar.w <= 0.0 {
            return;
        }
        self.glass(s, &l.bar, l.bar.h / 2.0, tone);
        let p = bar_parts(l.bar, badge_w);
        let c = ink(tone);
        let dim = with_alpha(c, 0.3);
        let cy = l.bar.y + l.bar.h / 2.0;
        self.glyph(
            s,
            "‹",
            20.0,
            &p.back,
            &if info.back { rgba(c) } else { dim },
        );
        self.glyph(
            s,
            "›",
            20.0,
            &p.forward,
            &if info.forward { rgba(c) } else { dim },
        );
        let star = if info.bookmarked { "★" } else { "☆" };
        let star_c = if info.bookmarked {
            rgba(STAR_ON)
        } else {
            rgba(c)
        };
        self.glyph(s, star, 15.0, &p.star, &star_c);
        let shown = display_address(&info.url);
        if mode == Mode::View || !shown.is_empty() {
            self.draw_lock(s, &p.lock, info.url.starts_with("https://"), c);
        }
        if mode == Mode::View {
            let (text, colour) = if shown.is_empty() {
                ("Search or type a URL".to_string(), with_alpha(c, 0.5))
            } else {
                (shown, rgba(c))
            };
            let tl = self.text_layout(&text, BAR_TEXT_PX, Some(p.address.w));
            self.label_at(s, &tl, p.address.x, cy, &colour);
        }
        if let (Some(r), Some((text, kind))) = (p.badge, self.badge_text()) {
            match kind {
                Badge::None => {
                    let tl = self.text_layout(&text, 12.0, None);
                    self.label_at(s, &tl, r.x, cy, &with_alpha(c, 0.7));
                }
                Badge::Count(_) | Badge::Quiet => {
                    let dot = if kind == Badge::Quiet {
                        with_alpha(c, 0.3)
                    } else {
                        rgba(GREEN)
                    };
                    let d = Rect {
                        x: r.x,
                        y: cy - 3.5,
                        w: 7.0,
                        h: 7.0,
                    };
                    s.push_rounded_clip(&rounded(&d, 3.5));
                    s.append_color(&dot, &grect(&d));
                    s.pop();
                    if !text.is_empty() {
                        let tl = self.text_layout(&text, 12.0, None);
                        self.label_at(s, &tl, r.x + 11.0, cy, &rgba(GREEN));
                    }
                }
            }
        }
    }

    fn draw_lock(&self, s: &gtk::Snapshot, r: &Rect, secure: bool, ink: [f32; 4]) {
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0 + 1.5);
        let colour = if secure {
            rgba(LOCK_GREEN)
        } else {
            with_alpha(ink, 0.45)
        };
        let stroke = gsk::Stroke::new(1.5);
        let body = Rect {
            x: cx - 5.0,
            y: cy - 2.0,
            w: 10.0,
            h: 7.0,
        };
        s.append_stroke(
            &polyline(&[
                (body.x + 2.0, body.y),
                (body.x + body.w - 2.0, body.y),
                (body.x + body.w, body.y + 2.0),
                (body.x + body.w, body.y + body.h - 2.0),
                (body.x + body.w - 2.0, body.y + body.h),
                (body.x + 2.0, body.y + body.h),
                (body.x, body.y + body.h - 2.0),
                (body.x, body.y + 2.0),
                (body.x + 2.0, body.y),
            ]),
            &stroke,
            &colour,
        );
        // Shackle: closed on https, lifted and open otherwise.
        let lift = if secure { 0.0 } else { 2.0 };
        let top = cy - 5.0 - lift;
        let mut pts = vec![(cx - 3.0, cy - 2.0 - lift)];
        pts.extend(arc(
            cx,
            top,
            3.0,
            std::f64::consts::PI,
            std::f64::consts::TAU,
        ));
        pts.push((cx + 3.0, if secure { cy - 2.0 } else { top + 1.0 }));
        s.append_stroke(&polyline(&pts), &stroke, &colour);
    }

    fn draw_beads(
        &self,
        s: &gtk::Snapshot,
        l: &Layout,
        info: &Info,
        hovered: Option<usize>,
        scroll: f64,
    ) {
        if l.beads.is_empty() {
            return;
        }
        let (lo, hi) = row_span(l, scroll);
        let shown = |c: &Circle| c.x >= lo - 0.5 && c.x <= hi + 0.5;
        let phase = self
            .frame_clock()
            .map(|f| f.frame_time() as f64 / 1e6 / SHIMMER_S * std::f64::consts::TAU);
        for (i, c) in l.beads.iter().enumerate().filter(|(_, c)| shown(c)) {
            let t = info.tabs.get(i).cloned().unwrap_or_default();
            let stops = bead_stops(t.colour, info.current == Some(i));
            self.draw_bead(s, c, stops, phase.filter(|_| t.loading));
        }
        if shown(&l.plus) {
            self.draw_bead(s, &l.plus, bead_stops(None, false), None);
            let slot = circle_rect(&l.plus);
            self.glyph(s, "+", 15.0, &slot, &gdk::RGBA::new(0.4, 0.4, 0.4, 1.0));
        }
        if let Some(p) = l.progress.filter(|p| shown(p)) {
            self.draw_bead(s, &p, bead_stops(None, false), None);
            let f = self
                .imp()
                .st
                .borrow()
                .download
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let start = -std::f64::consts::FRAC_PI_2;
            if f > 0.0 {
                let ring = arc(
                    p.x,
                    p.y,
                    p.r - 3.5,
                    start,
                    start + f * std::f64::consts::TAU,
                );
                s.append_stroke(&polyline(&ring), &gsk::Stroke::new(2.0), &rgba(GREEN));
            }
        }
        if let Some(c) = hovered.and_then(|i| l.beads.get(i)).filter(|c| shown(c)) {
            let (x, y) = close_spot(c);
            let spot = Circle { x, y, r: CLOSE_R };
            s.append_outset_shadow(
                &rounded(&circle_rect(&spot), CLOSE_R),
                &gdk::RGBA::new(0.0, 0.0, 0.0, 0.2),
                0.0,
                1.0,
                0.0,
                2.0,
            );
            s.push_rounded_clip(&rounded(&circle_rect(&spot), CLOSE_R));
            s.append_color(
                &gdk::RGBA::new(0.3, 0.3, 0.3, 0.9),
                &grect(&circle_rect(&spot)),
            );
            s.pop();
            let k = 2.3;
            let stroke = gsk::Stroke::new(1.4);
            let white = gdk::RGBA::new(1.0, 1.0, 1.0, 1.0);
            s.append_stroke(
                &polyline(&[(x - k, y - k), (x + k, y + k)]),
                &stroke,
                &white,
            );
            s.append_stroke(
                &polyline(&[(x - k, y + k), (x + k, y - k)]),
                &stroke,
                &white,
            );
        }
    }

    /// A glass bead: highlight, middle and rim colours; `phase` turns the highlight (loading).
    fn draw_bead(&self, s: &gtk::Snapshot, c: &Circle, stops: [[u8; 3]; 3], phase: Option<f64>) {
        let r = circle_rect(c);
        let rr = rounded(&r, c.r);
        s.append_outset_shadow(
            &rr,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.18),
            0.0,
            2.0,
            0.0,
            5.0,
        );
        let (hx, hy) = match phase {
            Some(a) => (c.x + 0.45 * c.r * a.cos(), c.y + 0.45 * c.r * a.sin()),
            None => (c.x - 0.3 * c.r, c.y - 0.4 * c.r),
        };
        let reach = (1.91 * c.r) as f32;
        let colour_stops = [
            gsk::ColorStop::new(0.0, rgb8(stops[0])),
            gsk::ColorStop::new(0.18, rgb8(stops[0])),
            gsk::ColorStop::new(0.45, rgb8(stops[1])),
            gsk::ColorStop::new(1.0, rgb8(stops[2])),
        ];
        s.push_rounded_clip(&rr);
        s.append_radial_gradient(
            &grect(&r),
            &point(hx, hy),
            reach,
            reach,
            0.0,
            1.0,
            &colour_stops,
        );
        s.pop();
        s.append_border(&rr, &[1.0; 4], &[gdk::RGBA::new(0.0, 0.0, 0.0, 0.06); 4]);
    }

    /// The tab's name in a small glass pill above its bead.
    fn draw_name(&self, s: &gtk::Snapshot, c: &Circle, name: &str, tone: Tone) {
        let tl = self.text_layout(&ellipsize(name, NAME_MAX), NAME_PX, None);
        let (tw, th) = tl.pixel_size();
        let (pw, ph) = (f64::from(tw) + 16.0, f64::from(th) + 6.0);
        let max_x = (f64::from(self.width()) - pw - 4.0).max(4.0);
        let r = Rect {
            x: (c.x - pw / 2.0).clamp(4.0, max_x),
            y: c.y - c.r - 3.0 - ph,
            w: pw,
            h: ph,
        };
        self.glass(s, &r, ph / 2.0, tone);
        self.label_at(s, &tl, r.x + 8.0, r.y + ph / 2.0, &rgba(ink(tone)));
    }
}

fn gather(w: &BrowserWindow) -> Info {
    let web = w.current_web();
    let tabs = w.tabs.borrow();
    let url = tabs.current().map(|t| t.url.clone()).unwrap_or_default();
    Info {
        tabs: tabs
            .list()
            .iter()
            .map(|t| BeadInfo {
                name: t.name(),
                colour: t.colour,
                loading: t.loading,
            })
            .collect(),
        current: tabs.current_index(),
        back: web.as_ref().is_some_and(|v| v.can_go_back()),
        forward: web.as_ref().is_some_and(|v| v.can_go_forward()),
        blocked: w.blocked().iter().map(|(_, n)| n).sum(),
        bookmarked: w.main_store().is_bookmarked(&url),
        private: w.private,
        url,
    }
}

fn install_css() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let css = gtk::CssProvider::new();
    css.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::{BEAD_R, layout};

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
    fn names_cut_to_max() {
        assert_eq!(ellipsize("Gmail", 32), "Gmail");
        let long = "a".repeat(40);
        let cut = ellipsize(&long, 32);
        assert_eq!(cut.chars().count(), 32);
        assert!(cut.ends_with('…'));
        assert_eq!(ellipsize("ééééé", 3), "éé…");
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
    fn badge_for_web_pages() {
        assert_eq!(badge("https://a.org", 12), Badge::Count(12));
        assert_eq!(badge("http://a.org", 0), Badge::Quiet);
        assert_eq!(badge("safnet://newtab", 0), Badge::None);
        assert_eq!(badge("file:///x.html", 3), Badge::Count(3));
        assert_eq!(badge("file:///x.html", 0), Badge::None);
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
