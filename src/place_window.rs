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
use crate::maps::places::{OsmId, Place};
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
/// known about each place. Main thread only.
#[derive(Default)]
pub struct Places {
    open: HashMap<PlaceKey, usize>,
    seeds: HashMap<OsmId, Place>,
    details: HashMap<OsmId, Details>,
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

    pub fn seed(&self, id: &OsmId) -> Option<Place> {
        self.seeds.get(id).cloned()
    }

    pub fn set_seed(&mut self, p: Place) {
        self.seeds.insert(p.id, p);
    }

    pub fn details(&self, id: &OsmId) -> Option<Details> {
        self.details.get(id).cloned()
    }

    pub fn set_details(&mut self, id: OsmId, d: Details) {
        self.details.insert(id, d);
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
            .seed(&key.1)
            .map_or_else(|| key.1.to_string(), |p| p.name);
        let view = web::place_view(&app.sessions, key.0);
        view.set_halign(gtk::Align::Center);
        view.set_valign(gtk::Align::Center);
        // An overlay child never sets the window's size, so the drop can shrink.
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        overlay.add_overlay(&view);
        let window = gtk::Window::builder()
            .application(&app.gtk)
            .title(title)
            .default_width(SIZE)
            .default_height(SIZE)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maps::place_key;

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

    #[test]
    fn caches_seed_and_details() {
        let mut p = Places::default();
        let n = id("W2");
        assert!(p.seed(&n).is_none() && p.details(&n).is_none());
        p.set_seed(Place {
            id: n,
            name: "A".into(),
            lat: 1.0,
            lon: 2.0,
            address: String::new(),
        });
        p.set_details(n, Details::default());
        assert_eq!(p.seed(&n).unwrap().name, "A");
        assert!(p.details(&n).is_some());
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
}
