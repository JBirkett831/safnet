//! Place drops: one small window per selected place (and kind of window),
//! showing `safnet://place?id=…`.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit6::WebView;
use webkit6::prelude::*;

use crate::app::App;
use crate::maps::details::Details;
use crate::maps::places::Place;
use crate::maps::{PlaceKey, place_uri};
use crate::outline::{Outline, inscribed_square_half};
use crate::web;

/// A place drop's size in logical px.
const SIZE: i32 = 360;
/// The page's side at that size (round drop): it is laid out for this and
/// zoomed to the square meniscus really gives it.
const PAGE: f64 = 254.0;
const CSS: &str = "window.safnet-place{background:#fafaf8;}";

/// Whether a selection opened a new place drop or found one open.
#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    New,
    Existing(usize),
}

/// The open place drops (by key, with their window numbers) and what is
/// known about each place, kept apart for private and normal windows.
/// Main thread only.
#[derive(Default)]
pub struct Places {
    open: HashMap<PlaceKey, usize>,
    seeds: HashMap<PlaceKey, Place>,
    details: HashMap<PlaceKey, Details>,
}

impl Places {
    /// `Existing(number)` if `key` has a drop; else records `number` for it.
    pub fn open_or_existing(&mut self, key: PlaceKey, number: usize) -> Opened {
        match self.open.get(&key) {
            Some(&n) => Opened::Existing(n),
            None => {
                self.open.insert(key, number);
                Opened::New
            }
        }
    }

    pub fn close(&mut self, key: &PlaceKey) {
        self.open.remove(key);
    }

    pub fn seed(&self, key: &PlaceKey) -> Option<Place> {
        self.seeds.get(key).cloned()
    }

    /// `p` as selected in a private (or normal) window.
    pub fn set_seed(&mut self, private: bool, p: Place) {
        self.seeds.insert((private, p.id), p);
    }

    pub fn details(&self, key: &PlaceKey) -> Option<Details> {
        self.details.get(key).cloned()
    }

    pub fn set_details(&mut self, key: PlaceKey, d: Details) {
        self.details.insert(key, d);
    }

    /// Keeps `d` only while the place is still known: a lookup that ends
    /// after `forget_private` must not bring a private entry back.
    pub fn cache_details(&mut self, key: PlaceKey, d: Details) {
        if self.seeds.contains_key(&key) {
            self.set_details(key, d);
        }
    }

    /// The last private window closed: nothing private is kept.
    pub fn forget_private(&mut self) {
        self.open.retain(|k, _| !k.0);
        self.seeds.retain(|k, _| !k.0);
        self.details.retain(|k, _| !k.0);
    }
}

/// A place drop: the place page in a square that fits inside the drop.
pub struct PlaceWindow {
    pub window: gtk::Window,
    pub number: usize,
    pub key: PlaceKey,
    /// The number of the browser window it was selected in.
    pub opener: usize,
    view: WebView,
}

impl PlaceWindow {
    pub fn new(app: &Rc<App>, number: usize, key: PlaceKey, opener: usize) -> Rc<Self> {
        install_css();
        let title = app
            .places
            .borrow()
            .seed(&key)
            .map_or_else(|| key.1.to_string(), |p| p.name);
        let me = Rc::downgrade(app);
        let view = web::place_view(&app.sessions, key.0, move |view, what, id| {
            // After WebKit's decision, on the main loop.
            let (me, view) = (me.clone(), view.clone());
            glib::idle_add_local_once(move || {
                if let Some(app) = me.upgrade() {
                    app.place_act(&view, what, id);
                }
            });
        });
        view.set_halign(gtk::Align::Center);
        view.set_valign(gtk::Align::Center);
        // A fixed size (min = max) asks meniscus for a small drop; the page
        // is an overlay child, so following the outline never changes it.
        let base = gtk::Box::new(gtk::Orientation::Vertical, 0);
        base.set_size_request(SIZE, SIZE);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&base));
        overlay.add_overlay(&view);
        let window = gtk::Window::builder()
            .application(&app.gtk)
            .title(title)
            .resizable(false)
            // meniscus draws the drop.
            .decorated(false)
            .child(&overlay)
            .build();
        window.add_css_class("safnet-place");
        let w = Rc::new(PlaceWindow {
            window,
            number,
            key,
            opener,
            view,
        });
        // Without meniscus's outline (no motion socket), the inscribed circle.
        w.set_outline(Outline::inscribed(f64::from(SIZE), f64::from(SIZE)));
        w.connect(Rc::downgrade(app));
        w.view.load_uri(&place_uri(&key.1));
        w
    }

    fn connect(&self, app: Weak<App>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let window = self.window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(w) = window.upgrade() {
                w.close();
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
        let key = self.key;
        self.window.connect_close_request(move |_| {
            if let Some(app) = app.upgrade() {
                app.place_closed(&key);
            }
            glib::Propagation::Proceed
        });
    }

    /// Whether `view` is this drop's page.
    pub fn holds(&self, view: &WebView) -> bool {
        &self.view == view
    }

    /// The page fills the biggest square inside the drop's outline, centred.
    pub fn set_outline(&self, o: Outline) {
        let side = (2.0 * inscribed_square_half(&o)).floor();
        let side = if side.is_finite() { side.max(1.0) } else { 1.0 } as i32;
        self.view.set_size_request(side, side);
        self.view
            .set_zoom_level((f64::from(side) / PAGE).clamp(0.25, 8.0));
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

/// Which browser window a place's website opens in: its opener (number,
/// private) while open, else the most recently used window of the same
/// kind (`recent`, most recent first); None means a new window of that kind.
pub fn pick_web_target(
    opener: Option<(usize, bool)>,
    recent: &[(usize, bool)],
    private: bool,
) -> Option<usize> {
    opener
        .into_iter()
        .chain(recent.iter().copied())
        .find(|&(_, p)| p == private)
        .map(|(n, _)| n)
}

/// Place drops go when the last browser window closes.
pub fn closes_places(browser_windows_left: usize) -> bool {
    browser_windows_left == 0
}

/// Whether a (private or normal) place drop goes, with this many normal and
/// private browser windows left: all go with the last window, private ones
/// with the last private window.
pub fn closes_place(private: bool, normal_left: usize, private_left: usize) -> bool {
    closes_places(normal_left + private_left) || (private && private_left == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maps::place_key;
    use crate::maps::places::OsmId;

    fn id(s: &str) -> OsmId {
        OsmId::parse(s).unwrap()
    }

    #[test]
    fn select_same_place_presents_existing() {
        let mut p = Places::default();
        let k = place_key(false, &id("N1"));
        assert_eq!(p.open_or_existing(k, 3), Opened::New);
        assert_eq!(p.open_or_existing(k, 4), Opened::Existing(3));
        // The private drop of the same place is another drop.
        assert_eq!(
            p.open_or_existing(place_key(true, &id("N1")), 5),
            Opened::New
        );
        p.close(&k);
        assert_eq!(p.open_or_existing(k, 6), Opened::New);
    }

    fn place(n: OsmId, name: &str) -> Place {
        Place {
            id: n,
            name: name.into(),
            lat: 1.0,
            lon: 2.0,
            address: String::new(),
        }
    }

    #[test]
    fn caches_seed_and_details() {
        let mut p = Places::default();
        let n = id("W2");
        let k = place_key(false, &n);
        assert!(p.seed(&k).is_none() && p.details(&k).is_none());
        p.set_seed(false, place(n, "A"));
        p.set_details(k, Details::default());
        assert_eq!(p.seed(&k).unwrap().name, "A");
        assert!(p.details(&k).is_some());
    }

    #[test]
    fn late_details_do_not_bring_back_private_entries() {
        let mut p = Places::default();
        let n = id("N9");
        let k = place_key(true, &n);
        p.set_seed(true, place(n, "Secret"));
        p.forget_private();
        p.cache_details(k, Details::default());
        assert!(p.details(&k).is_none());
        p.set_seed(true, place(n, "Secret"));
        p.cache_details(k, Details::default());
        assert!(p.details(&k).is_some());
    }

    #[test]
    fn private_places_kept_apart_and_forgotten() {
        let mut p = Places::default();
        let n = id("N9");
        let (normal, private) = (place_key(false, &n), place_key(true, &n));
        p.set_seed(true, place(n, "Secret"));
        p.set_details(private, Details::default());
        // A private selection or lookup never serves the normal page.
        assert!(p.seed(&normal).is_none() && p.details(&normal).is_none());
        p.set_seed(false, place(n, "Open"));
        assert_eq!(p.seed(&private).unwrap().name, "Secret");
        assert_eq!(p.open_or_existing(private, 1), Opened::New);
        assert_eq!(p.open_or_existing(normal, 2), Opened::New);
        p.forget_private();
        assert!(p.seed(&private).is_none() && p.details(&private).is_none());
        assert_eq!(p.open_or_existing(private, 3), Opened::New);
        assert_eq!(p.seed(&normal).unwrap().name, "Open");
        assert_eq!(p.open_or_existing(normal, 4), Opened::Existing(2));
    }

    #[test]
    fn website_tab_goes_to_opener_or_same_kind() {
        let recent = [(4, true), (2, false), (1, false)];
        // The opener while it is open.
        assert_eq!(pick_web_target(Some((1, false)), &recent, false), Some(1));
        // Opener gone: the most recent window of the same kind.
        assert_eq!(pick_web_target(None, &recent, false), Some(2));
        assert_eq!(pick_web_target(None, &recent, true), Some(4));
        // Never a window of the other kind.
        assert_eq!(pick_web_target(None, &[(2, false)], true), None);
        assert_eq!(pick_web_target(Some((2, false)), &recent, true), Some(4));
        assert_eq!(pick_web_target(None, &[], false), None);
    }

    #[test]
    fn place_windows_close_with_last_browser_window() {
        assert!(closes_places(0));
        assert!(!closes_places(1));
    }

    #[test]
    fn private_place_windows_close_with_last_private_window() {
        // The last private window closed, normal ones left.
        assert!(closes_place(true, 1, 0));
        assert!(!closes_place(false, 1, 0));
        // Private windows still open.
        assert!(!closes_place(true, 1, 1));
        assert!(!closes_place(true, 0, 1));
        // No windows at all: every drop goes.
        assert!(closes_place(false, 0, 0));
        assert!(closes_place(true, 0, 0));
    }
}
