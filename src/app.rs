//! The application: WebKit sessions, windows, quit-time forgetting and list refresh.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit6::prelude::WebViewExt;
use webkit6::{UserContentFilter, UserContentFilterStore, WebsiteData, WebsiteDataTypes};

use crate::blocking::{self, Lists, Matcher};
use crate::chrome::Chrome;
use crate::downloads::Downloads;
use crate::maps::places::OsmId;
use crate::maps::{ActKind, MapView, PlaceKey, Selection, place_key};
use crate::place_window::{Opened, PlaceWindow, Places, closes_place, pick_web_target};
use crate::privacy::{ThirdParty, cookie_policy, to_forget};
use crate::store::Store;
use crate::web::{self, BLOCKS_ID, FILTER_ID, Sessions};
use crate::window::BrowserWindow;

const APP_ID: &str = "org.safyre.SafNet";
/// What "Yes" to "Make SafNet your default browser?" runs.
pub const MAKE_DEFAULT: [&str; 4] = [
    "xdg-settings",
    "set",
    "default-web-browser",
    "safnet.desktop",
];
/// How often a running browser checks whether the lists are due.
const LIST_CHECK: Duration = Duration::from_secs(6 * 60 * 60);
/// How long web pages wait for the first filter before loading without it.
const FILTER_WAIT: Duration = Duration::from_secs(15);
/// How long quitting waits for the website data cleanup.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub private: bool,
    pub urls: Vec<String>,
}

/// `args` without the program name: `--private` and URLs/paths in order.
pub fn parse_args(args: &[String]) -> Launch {
    let mut launch = Launch {
        private: false,
        urls: Vec::new(),
    };
    let mut options = true;
    for arg in args {
        match arg.as_str() {
            "--" if options => options = false,
            "--private" if options => launch.private = true,
            _ => launch.urls.push(arg.clone()),
        }
    }
    launch
}

/// A stable fingerprint of the list text (FNV-1a 64), to know when to recompile.
pub fn list_hash(lists: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: u8| {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for (i, list) in lists.iter().enumerate() {
        if i > 0 {
            eat(0); // separator, so moving text between lists changes the hash
        }
        list.bytes().for_each(&mut eat);
    }
    format!("{h:016x}")
}

/// The fingerprint of the filter built from `lists` and the `blocked` sites.
pub fn filter_hash(lists: &[&str], blocked: &[String]) -> String {
    let mut sites: Vec<&str> = blocked.iter().map(String::as_str).collect();
    sites.sort_unstable();
    sites.dedup();
    let sites = sites.join("\n");
    let mut refs = lists.to_vec();
    refs.push(blocking::PING_RULE);
    // No blocked sites: the same hash as before sites could be blocked.
    if !sites.is_empty() {
        refs.push(&sites);
    }
    list_hash(&refs)
}

/// Cookie policies for the [normal, private] sessions: the active window's session follows
/// its current tab's site; the other session refuses third-party cookies.
pub fn session_policies(
    active_private: bool,
    site: &str,
    allowed: &HashSet<String>,
) -> [ThirdParty; 2] {
    let own = cookie_policy(site, allowed);
    if active_private {
        [ThirdParty::Refuse, own]
    } else {
        [own, ThirdParty::Refuse]
    }
}

/// SAFNET_DEBUG logging (tab URLs, site names): debug builds only.
pub fn debugging() -> bool {
    cfg!(debug_assertions) && std::env::var_os("SAFNET_DEBUG").is_some()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Runs SafNet (single instance: later launches open windows/tabs in the first one).
pub fn run() {
    let gtk_app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let app: Rc<RefCell<Option<Rc<App>>>> = Rc::default();
    let cell = app.clone();
    gtk_app.connect_startup(move |gtk_app| {
        let a = App::new(gtk_app);
        a.start();
        *cell.borrow_mut() = Some(a);
    });
    let cell = app.clone();
    gtk_app.connect_command_line(move |_, cmd| {
        let args: Vec<String> = cmd
            .arguments()
            .iter()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let mut launch = parse_args(&args);
        for url in &mut launch.urls {
            // An existing local path opens as a file; everything else is typed text.
            if !url.contains("://") {
                let file = cmd.create_file_for_arg(url.as_str());
                if file.query_exists(gio::Cancellable::NONE) {
                    *url = file.uri().to_string();
                }
            }
        }
        if let Some(a) = cell.borrow().as_ref() {
            a.launch(launch);
        }
        glib::ExitCode::SUCCESS
    });
    let cell = app;
    gtk_app.connect_shutdown(move |_| {
        if let Some(a) = cell.borrow_mut().take() {
            a.shutdown();
        }
    });
    gtk_app.run();
}

pub struct App {
    pub gtk: gtk::Application,
    pub sessions: Sessions,
    /// The normal (on-disk) store; private windows have their own in memory.
    pub store: Rc<Store>,
    /// False when the store couldn't be opened: without the kept list, no cleanup runs.
    on_disk: bool,
    /// This session's downloads (never saved).
    pub downloads: Rc<Downloads>,
    /// The first-run question was shown in this run.
    asked_default: Cell<bool>,
    lists: PathBuf,
    filters: UserContentFilterStore,
    filter: RefCell<Option<UserContentFilter>>,
    /// The blocked sites' rules alone, for views on allowed sites (None: no sites).
    block_filter: RefCell<Option<UserContentFilter>>,
    /// The blocked sites (the store's list, kept in memory for every navigation).
    blocked: RefCell<HashSet<String>>,
    /// The blocked sites the compiled filters have rules for.
    covered: RefCell<HashSet<String>>,
    compiling: Cell<bool>,
    compile_again: Cell<bool>,
    matcher: RefCell<Option<Rc<Matcher>>>,
    matcher_started: Cell<bool>,
    windows: RefCell<Vec<Rc<BrowserWindow>>>,
    /// Browser window numbers, the most recently active first.
    recent: RefCell<Vec<usize>>,
    /// The place drops and what is known about their places.
    pub places: Rc<RefCell<Places>>,
    place_windows: RefCell<Vec<Rc<PlaceWindow>>>,
    /// The connection to meniscus's motion socket.
    link: RefCell<Option<Rc<crate::shape::Link>>>,
    /// Browser and place windows are numbered alike, in creation order.
    next_number: Cell<usize>,
    /// Launches waiting for startup (stored filter, interrupted cleanup).
    queued: RefCell<Option<Vec<Launch>>>,
    cleaning: Cell<bool>,
    /// A list download is under way.
    fetching: Cell<bool>,
    /// Web pages are waiting for the filter (its timeout is set).
    filter_wait: Cell<bool>,
    /// The filter didn't come in time (or failed): pages load without it.
    filter_gave_up: Cell<bool>,
    /// Keeps the app running while a download saves, even with no window open.
    download_hold: RefCell<Option<gio::ApplicationHoldGuard>>,
}

impl App {
    fn new(gtk_app: &gtk::Application) -> Rc<App> {
        let data = glib::user_data_dir().join("safnet");
        let cache = glib::user_cache_dir().join("safnet");
        let (store, on_disk) = match Store::open(&data.join("safnet.sqlite")) {
            Ok(store) => (store, true),
            Err(e) => {
                eprintln!(
                    "safnet: can't open the store ({e}); nothing will be saved, and website \
                     data is left alone this run so kept sign-ins aren't lost"
                );
                (Store::memory(), false)
            }
        };
        let filters = cache.join("filters");
        let sessions = Sessions::new(&data, &cache);
        let downloads = Downloads::new();
        downloads.watch(&sessions.normal, false);
        downloads.watch(&sessions.private, true);
        let store = Rc::new(store);
        let places = Rc::new(RefCell::new(Places::default()));
        let blocked = RefCell::new(store.blocked());
        Rc::new_cyclic(|me| {
            web::register_pages(store.clone(), places.clone(), me.clone());
            App {
                gtk: gtk_app.clone(),
                sessions,
                store,
                on_disk,
                downloads,
                asked_default: Cell::new(false),
                lists: data.join("lists"),
                filters: UserContentFilterStore::new(&filters.to_string_lossy()),
                filter: RefCell::new(None),
                block_filter: RefCell::new(None),
                blocked,
                covered: RefCell::new(HashSet::new()),
                compiling: Cell::new(false),
                compile_again: Cell::new(false),
                matcher: RefCell::new(None),
                matcher_started: Cell::new(false),
                windows: RefCell::new(Vec::new()),
                recent: RefCell::new(Vec::new()),
                places,
                place_windows: RefCell::new(Vec::new()),
                link: RefCell::new(None),
                next_number: Cell::new(0),
                queued: RefCell::new(Some(Vec::new())),
                cleaning: Cell::new(false),
                fetching: Cell::new(false),
                filter_wait: Cell::new(false),
                filter_gave_up: Cell::new(false),
                download_hold: RefCell::new(None),
            }
        })
    }

    /// Loads the stored filter and finishes an interrupted cleanup before any window opens.
    fn start(self: &Rc<Self>) {
        // meniscus tells each window the drop's real outline (surface px are
        // the window's logical px, which the chrome lays out in).
        let me = Rc::downgrade(self);
        let link = crate::shape::connect(move |number, outline| {
            let Some(app) = me.upgrade() else { return };
            if let Some(w) = app.windows.borrow().iter().find(|w| w.number == number) {
                w.chrome.set_outline(outline);
            }
            if let Some(p) = app.place_window(|p| p.number == number) {
                p.set_outline(outline);
            }
        });
        *self.link.borrow_mut() = Some(link);
        let me = Rc::downgrade(self);
        self.downloads.on_change(move || {
            if let Some(app) = me.upgrade() {
                let running = app.downloads.running() > 0;
                let mut hold = app.download_hold.borrow_mut();
                if running && hold.is_none() {
                    *hold = Some(app.gtk.hold());
                } else if !running {
                    hold.take();
                }
                drop(hold);
                for w in app.windows.borrow().iter() {
                    w.chrome.downloads_changed();
                }
            }
        });
        let hold = self.gtk.hold();
        let jobs = Rc::new(Cell::new(2));
        let done = {
            let app = self.clone();
            let hold = RefCell::new(Some(hold));
            Rc::new(move || {
                jobs.set(jobs.get() - 1);
                if jobs.get() == 0 {
                    app.ready();
                    hold.borrow_mut().take();
                }
            })
        };
        let (app, filter_done) = (self.clone(), done.clone());
        self.filters
            .load(FILTER_ID, gio::Cancellable::NONE, move |r| {
                if let Ok(f) = r {
                    *app.filter.borrow_mut() = Some(f);
                }
                filter_done();
            });
        if self.on_disk && self.store.pref("cleanup_pending").as_deref() == Some("1") {
            self.cleanup(move || done());
        } else {
            done();
        }
    }

    fn ready(self: &Rc<Self>) {
        let queued = self.queued.borrow_mut().take().unwrap_or_default();
        for launch in queued {
            self.launch(launch);
        }
        self.refresh_filter();
        self.fetch_lists_if_due();
        // A long-running browser still refreshes weekly.
        let me = Rc::downgrade(self);
        glib::timeout_add_local(LIST_CHECK, move || match me.upgrade() {
            Some(app) => {
                app.fetch_lists_if_due();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    fn fetch_lists_if_due(self: &Rc<Self>) {
        let last = self
            .store
            .pref("lists_fetched")
            .and_then(|s| s.parse().ok());
        let lists = Lists {
            dir: self.lists.clone(),
        };
        if lists.due(last, now_secs()) && !self.fetching.replace(true) {
            self.fetch_lists();
        }
    }

    fn launch(self: &Rc<Self>, launch: Launch) {
        if let Some(queue) = self.queued.borrow_mut().as_mut() {
            queue.push(launch);
            return;
        }
        // URLs for a running browser become tabs in its active normal window.
        let target = self.gtk.active_window().and_then(|active| {
            let windows = self.windows.borrow();
            windows
                .iter()
                .find(|w| w.window.upcast_ref::<gtk::Window>() == &active)
                .cloned()
        });
        match target {
            Some(w) if !launch.private && !w.private && !launch.urls.is_empty() => {
                for url in &launch.urls {
                    w.open(url);
                }
                w.window.present();
            }
            _ => self.open_window(launch.private, &launch.urls),
        }
    }

    pub fn open_window(self: &Rc<Self>, private: bool, urls: &[String]) {
        if !private && self.on_disk {
            // Data may now be written: if we're killed, the next start cleans up.
            self.set_pref("cleanup_pending", "1");
        }
        let number = self.next_number.get();
        self.next_number.set(number + 1);
        let w = BrowserWindow::new(self, private, number, urls);
        w.window.present();
        if !private
            && self.store.pref("asked_default").is_none()
            && !self.asked_default.replace(true)
        {
            w.chrome.ask_default();
        }
        self.windows.borrow_mut().push(w);
    }

    /// Either answer means the question isn't asked again; Yes runs `MAKE_DEFAULT`
    /// and tells `chrome` if that failed.
    pub fn answer_default(&self, yes: bool, chrome: &Chrome) {
        self.set_pref("asked_default", "1");
        if !yes {
            return;
        }
        let argv: Vec<&std::ffi::OsStr> = MAKE_DEFAULT.iter().map(std::ffi::OsStr::new).collect();
        let quiet = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
        match gio::Subprocess::newv(&argv, quiet) {
            Ok(p) => {
                let chrome = chrome.downgrade();
                p.wait_check_async(gio::Cancellable::NONE, move |r| {
                    if let Err(e) = r {
                        eprintln!("safnet: making SafNet the default browser: {e}");
                        if let Some(c) = chrome.upgrade() {
                            c.default_failed();
                        }
                    }
                });
            }
            Err(e) => {
                eprintln!("safnet: making SafNet the default browser: {e}");
                chrome.default_failed();
            }
        }
    }

    pub fn window_closed(self: &Rc<Self>, number: usize) {
        let closed = {
            let mut windows = self.windows.borrow_mut();
            let i = windows.iter().position(|w| w.number == number);
            i.map(|i| windows.remove(i).private)
        };
        let Some(was_private) = closed else { return };
        self.recent.borrow_mut().retain(|&n| n != number);
        let (private_left, normal_left) = {
            let windows = self.windows.borrow();
            let private = windows.iter().filter(|w| w.private).count();
            (private, windows.len() - private)
        };
        let closing: Vec<_> = self
            .place_windows
            .borrow()
            .iter()
            .filter(|p| closes_place(p.key.0, normal_left, private_left))
            .cloned()
            .collect();
        for p in closing {
            p.window.close();
        }
        let left = |private: bool| self.windows.borrow().iter().any(|w| w.private == private);
        if was_private {
            if !left(true) {
                self.reset_private();
            }
        } else if !left(false) && self.on_disk {
            // Keep running until the cleanup is done (or times out).
            let hold = Rc::new(RefCell::new(Some(self.gtk.hold())));
            let h = hold.clone();
            glib::timeout_add_local_once(CLEANUP_TIMEOUT, move || {
                h.borrow_mut().take();
            });
            self.cleanup(move || {
                hold.borrow_mut().take();
            });
        }
    }

    /// A browser window became the active one.
    pub fn window_activated(&self, number: usize) {
        let mut recent = self.recent.borrow_mut();
        recent.retain(|&n| n != number);
        recent.insert(0, number);
    }

    fn place_window(&self, f: impl Fn(&PlaceWindow) -> bool) -> Option<Rc<PlaceWindow>> {
        self.place_windows.borrow().iter().find(|p| f(p)).cloned()
    }

    fn browser_window(&self, f: impl Fn(&BrowserWindow) -> bool) -> Option<Rc<BrowserWindow>> {
        self.windows.borrow().iter().find(|w| f(w)).cloned()
    }

    /// A place was selected on the Maps page in `from_view`: its drop comes
    /// forward, or opens beside the browser window. The opener's number.
    pub fn select_place(
        self: &Rc<Self>,
        from_view: &webkit6::WebView,
        sel: Selection,
    ) -> Option<usize> {
        let opener = self.browser_window(|w| w.holds_view(from_view))?;
        let sel_xy = (sel.x, sel.y);
        let key = place_key(opener.private, &sel.place.id);
        self.places.borrow_mut().set_seed(opener.private, sel.place);
        let number = self.next_number.get();
        let opened = self.places.borrow_mut().open_or_existing(key, number);
        if debugging() {
            eprintln!(
                "safnet: select {} from w{}: {opened:?}",
                key.1, opener.number
            );
        }
        if let Opened::Existing(n) = opened {
            if let Some(p) = self.place_window(|p| p.number == n) {
                p.window.present();
                return Some(opener.number);
            }
            // The registry outlived its window: a fresh drop.
            let mut places = self.places.borrow_mut();
            places.close(&key);
            places.open_or_existing(key, number);
        }
        self.next_number.set(number + 1);
        let p = PlaceWindow::new(self, number, key, opener.number);
        self.place_windows.borrow_mut().push(p.clone());
        self.send_rise(&opener, from_view, &sel_xy);
        p.window.present();
        Some(opener.number)
    }

    /// Tells meniscus the next window grows out of the clicked spot.
    fn send_rise(&self, opener: &BrowserWindow, view: &webkit6::WebView, css: &(f64, f64)) {
        let Some(link) = self.link.borrow().clone() else {
            return;
        };
        let Some(spot) = view.compute_point(&opener.window, &gtk::graphene::Point::new(0., 0.))
        else {
            return;
        };
        let (x, y) = crate::shape::rise_point(
            *css,
            view.zoom_level(),
            (f64::from(spot.x()), f64::from(spot.y())),
            opener.window.surface_transform(),
        );
        link.rise(opener.number, x, y);
    }

    /// A place drop closed.
    pub fn place_closed(&self, key: &PlaceKey) {
        self.places.borrow_mut().close(key);
        self.place_windows.borrow_mut().retain(|p| &p.key != key);
    }

    /// The browser window a place drop's actions go to: its opener while open,
    /// else the most recent window of the same kind; None: open a new one.
    pub fn web_target(&self, opener: usize, private: bool) -> Option<Rc<BrowserWindow>> {
        let windows = self.windows.borrow();
        let kind = |n: usize| {
            windows
                .iter()
                .find(|w| w.number == n)
                .map(|w| (n, w.private))
        };
        let mut recent: Vec<_> = self
            .recent
            .borrow()
            .iter()
            .filter_map(|&n| kind(n))
            .collect();
        // Then windows never active yet, newest first.
        for w in windows.iter().rev() {
            if !recent.iter().any(|&(n, _)| n == w.number) {
                recent.push((w.number, w.private));
            }
        }
        let n = pick_web_target(kind(opener), &recent, private)?;
        windows.iter().find(|w| w.number == n).cloned()
    }

    /// A place drop's button: everything it uses comes from what Rust knows
    /// about the place, never from the page.
    pub fn place_act(self: &Rc<Self>, from_view: &webkit6::WebView, what: ActKind, id: OsmId) {
        let Some(p) = self.place_window(|p| p.holds(from_view) && p.key.1 == id) else {
            return;
        };
        let private = p.key.0;
        let (seed, details) = {
            let places = self.places.borrow();
            (places.seed(&p.key), places.details(&p.key))
        };
        let Some(seed) = seed else { return };
        match what {
            ActKind::Web => {
                let Some(site) = details.and_then(|d| d.website) else {
                    return;
                };
                match self.web_target(p.opener, private) {
                    Some(w) => {
                        w.open_tab(&site, true, None);
                        w.window.present();
                    }
                    None => self.open_window(private, &[site]),
                }
            }
            ActKind::Copy => {
                let address = details.and_then(|d| d.address).unwrap_or(seed.address);
                if let (false, Some(display)) = (address.is_empty(), gtk::gdk::Display::default()) {
                    display.clipboard().set_text(&address);
                }
            }
            ActKind::Show => match self.web_target(p.opener, private) {
                Some(w) => {
                    // The tab's url says Maps; the view must really show it
                    // (a page it navigated to meanwhile gets no script).
                    let shown = |v: &webkit6::WebView| {
                        v.uri().is_some_and(|u| {
                            crate::search_page::parse_uri(&u)
                                .is_some_and(|r| r.tab == crate::search::Tab::Maps)
                        })
                    };
                    if let Some((tab, view)) = w.maps_tab().filter(|(_, v)| shown(v)) {
                        w.switch_tab(tab);
                        let js = format!(
                            "window.safnetMaps && safnetMaps.show({},{},'{}')",
                            seed.lon, seed.lat, seed.id
                        );
                        view.evaluate_javascript(&js, None, None, gio::Cancellable::NONE, |_| {});
                    } else {
                        w.open_tab(&show_uri(&seed.name, seed.lon, seed.lat), true, None);
                    }
                    w.window.present();
                }
                None => self.open_window(private, &[show_uri(&seed.name, seed.lon, seed.lat)]),
            },
        }
    }

    /// The last private window closed: the private session forgets everything, so the
    /// next private window starts clean.
    fn reset_private(&self) {
        if let Some(manager) = self.sessions.private.website_data_manager() {
            if let Some(icons) = manager.favicon_database() {
                icons.clear();
            }
            manager.clear(
                WebsiteDataTypes::ALL,
                glib::TimeSpan::from_seconds(0),
                gio::Cancellable::NONE,
                |r| match r {
                    Err(e) => eprintln!("safnet: forgetting the private session: {e}"),
                    Ok(()) if debugging() => eprintln!("safnet: private session reset"),
                    Ok(()) => {}
                },
            );
        }
        self.downloads.forget(|d| d.private);
        self.places.borrow_mut().forget_private();
    }

    fn set_pref(&self, key: &str, value: &str) {
        if let Err(e) = self.store.set_pref(key, value) {
            eprintln!("safnet: saving {key}: {e}");
        }
    }

    /// The compiled content filter, once loaded or compiled.
    pub fn filter(&self) -> Option<UserContentFilter> {
        self.filter.borrow().clone()
    }

    /// True once pages stopped waiting for the filter (timeout or failed compile).
    pub fn gave_up_on_filter(&self) -> bool {
        self.filter_gave_up.get()
    }

    /// A page waits for the filter: after FILTER_WAIT it loads anyway.
    pub fn wait_for_filter(self: &Rc<Self>) {
        if self.filter_wait.replace(true) {
            return;
        }
        let me = Rc::downgrade(self);
        glib::timeout_add_local_once(FILTER_WAIT, move || {
            if let Some(app) = me.upgrade() {
                app.give_up_on_filter();
            }
        });
    }

    fn give_up_on_filter(&self) {
        if self.filter.borrow().is_some() || self.filter_gave_up.replace(true) {
            return;
        }
        if debugging() {
            eprintln!("safnet: no filter yet: loading waiting pages without it");
        }
        for w in self.windows.borrow().iter() {
            w.load_waiting();
        }
    }

    /// The matcher for counting blocked resources; built on a worker thread on first use.
    pub fn matcher(self: &Rc<Self>) -> Option<Rc<Matcher>> {
        if let Some(m) = self.matcher.borrow().as_ref() {
            return Some(m.clone());
        }
        if !self.matcher_started.replace(true) {
            let app = self.clone();
            let dir = self.lists.clone();
            glib::spawn_future_local(async move {
                let built = gio::spawn_blocking(move || {
                    let lists = Lists { dir }.current();
                    Matcher::new(&lists.iter().map(String::as_str).collect::<Vec<_>>())
                })
                .await;
                if let Ok(m) = built {
                    *app.matcher.borrow_mut() = Some(Rc::new(m));
                    for w in app.windows.borrow().iter() {
                        w.recount();
                    }
                }
            });
        }
        None
    }

    /// The site of `uri` if the person blocked it.
    pub fn blocked_site(&self, uri: &str) -> Option<String> {
        blocking::blocked_target(uri, &self.blocked.borrow())
    }

    /// Whether the person blocked `site`.
    pub fn is_blocked(&self, site: &str) -> bool {
        self.blocked.borrow().contains(site)
    }

    /// The blocked sites, sorted.
    pub fn blocked_sites(&self) -> Vec<String> {
        let mut sites: Vec<String> = self.blocked.borrow().iter().cloned().collect();
        sites.sort();
        sites
    }

    /// Whether the compiled filters already have the blocked `site`'s rules.
    pub fn covers(&self, site: &str) -> bool {
        self.covered.borrow().contains(site)
    }

    /// The filter with only the blocked sites' rules, for views on allowed sites.
    pub fn block_filter(&self) -> Option<UserContentFilter> {
        self.block_filter.borrow().clone()
    }

    /// Blocks (or unblocks) a site for every window, private ones included: at
    /// once for navigation, and in the filters once they are rebuilt.
    pub fn set_blocked(self: &Rc<Self>, site: &str, blocked: bool) {
        if let Err(e) = self.store.block(site, blocked) {
            eprintln!("safnet: blocking {site}: {e}");
        }
        if blocked {
            self.blocked.borrow_mut().insert(site.to_string());
        } else {
            self.blocked.borrow_mut().remove(site);
        }
        for w in self.windows.borrow().iter() {
            w.blocks_changed(site, blocked);
        }
        self.refresh_filter();
    }

    /// Every window hears that `site` may (or may no longer) use the microphone.
    pub fn mic_changed(&self, site: &str, on: bool) {
        for w in self.windows.borrow().iter() {
            w.mic_changed(site, on);
        }
    }

    /// Recompiles the WebKit filter when the list text or the blocked sites changed
    /// (or none is stored), and the blocked sites' own filter.
    fn refresh_filter(self: &Rc<Self>) {
        if self.compiling.replace(true) {
            self.compile_again.set(true);
            return;
        }
        let app = self.clone();
        let dir = self.lists.clone();
        let blocked = self.blocked_sites();
        let old = self.store.pref("filter_hash");
        let have = self.filter.borrow().is_some();
        glib::spawn_future_local(async move {
            let sites = blocked.clone();
            let job = gio::spawn_blocking(move || {
                let lists = Lists { dir }.current();
                let refs: Vec<&str> = lists.iter().map(String::as_str).collect();
                let hash = filter_hash(&refs, &sites);
                if have && old.as_deref() == Some(hash.as_str()) {
                    return None;
                }
                let json = blocking::webkit_filter_with(&refs, &sites);
                Some(json.map(|json| (hash, json)))
            });
            // Whether the filter now matches `blocked`.
            let (mut current, mut changed) = (have, false);
            match job.await {
                Ok(Some(Ok((hash, json)))) => {
                    current = app.save_filter(hash, json).await;
                    changed = current;
                }
                Ok(Some(Err(e))) => {
                    eprintln!("safnet: converting the lists: {e}");
                    current = false;
                }
                Ok(None) => {}
                Err(_) => current = false,
            }
            match app.save_blocks(&blocked).await {
                Some(c) => changed |= c,
                None => current = false,
            }
            *app.covered.borrow_mut() = if current {
                blocked.into_iter().collect()
            } else {
                HashSet::new()
            };
            if changed {
                for w in app.windows.borrow().iter() {
                    w.filter_changed();
                }
            }
            app.compiled();
        });
    }

    /// Compiles and keeps the lists' filter; true when it worked.
    async fn save_filter(&self, hash: String, json: String) -> bool {
        let bytes = glib::Bytes::from_owned(json.into_bytes());
        match self.filters.save_future(FILTER_ID, &bytes).await {
            Ok(f) => {
                *self.filter.borrow_mut() = Some(f);
                self.set_pref("filter_hash", &hash);
                if debugging() {
                    eprintln!("safnet: filter ready");
                }
                true
            }
            Err(e) => {
                eprintln!("safnet: compiling the filter: {e}");
                false
            }
        }
    }

    /// Compiles the blocked sites' own filter (none for no sites): whether it
    /// changed, or None when it failed.
    async fn save_blocks(&self, sites: &[String]) -> Option<bool> {
        if sites.is_empty() {
            return Some(self.block_filter.borrow_mut().take().is_some());
        }
        let rules: Vec<serde_json::Value> = sites
            .iter()
            .flat_map(|s| blocking::site_block_rules(s))
            .collect();
        let json = serde_json::Value::Array(rules).to_string();
        let bytes = glib::Bytes::from_owned(json.into_bytes());
        match self.filters.save_future(BLOCKS_ID, &bytes).await {
            Ok(f) => {
                *self.block_filter.borrow_mut() = Some(f);
                if debugging() {
                    eprintln!("safnet: block filter ready ({} sites)", sites.len());
                }
                Some(true)
            }
            Err(e) => {
                eprintln!("safnet: compiling the blocked sites: {e}");
                None
            }
        }
    }

    fn compiled(self: &Rc<Self>) {
        self.compiling.set(false);
        if self.compile_again.replace(false) {
            self.refresh_filter();
        } else {
            // No filter came of it: don't keep pages waiting.
            self.give_up_on_filter();
            for w in self.windows.borrow().iter() {
                w.resume_unblocked();
            }
        }
    }

    /// Weekly: download both lists, keep valid ones, recompile. Until both came,
    /// the next check (LIST_CHECK) tries again.
    fn fetch_lists(self: &Rc<Self>) {
        let app = self.clone();
        let dir = self.lists.clone();
        glib::spawn_future_local(async move {
            let fetched = gio::spawn_blocking(move || Lists { dir }.refresh(blocking::fetch)).await;
            app.fetching.set(false);
            let Ok(fetched) = fetched else { return };
            if fetched.all {
                app.set_pref("lists_fetched", &now_secs().to_string());
            }
            if fetched.some {
                // A matcher built from the old lists is rebuilt on next use.
                app.matcher.borrow_mut().take();
                app.matcher_started.set(false);
                app.refresh_filter();
            }
        });
    }

    /// Removes website data of every site that isn't kept, then calls `done`.
    fn cleanup(self: &Rc<Self>, done: impl FnOnce() + 'static) {
        let Some(manager) = self.sessions.normal.website_data_manager() else {
            done();
            return;
        };
        self.set_pref("cleanup_pending", "1");
        self.cleaning.set(true);
        // Favicons aren't website data and can't be removed per site: forget them all
        // (kept sites fetch theirs again).
        if let Some(icons) = manager.favicon_database() {
            icons.clear();
        }
        let app = self.clone();
        let finish = move |ok: bool| {
            // Still pending if it failed or a normal window opened meanwhile.
            if ok && !app.windows.borrow().iter().any(|w| !w.private) {
                app.set_pref("cleanup_pending", "0");
            }
            app.cleaning.set(false);
            if debugging() {
                eprintln!("safnet: cleanup done (ok={ok})");
            }
            done();
        };
        let kept = self.store.kept();
        let m = manager.clone();
        manager.fetch(WebsiteDataTypes::ALL, gio::Cancellable::NONE, move |r| {
            let all = match r {
                Ok(all) => all,
                Err(e) => {
                    eprintln!("safnet: listing website data: {e}");
                    return finish(false);
                }
            };
            let doomed = forgettable(&all, &kept);
            if debugging() {
                let names: Vec<_> = doomed.iter().filter_map(|d| d.name()).collect();
                eprintln!("safnet: cleanup forgets {names:?} of {} sites", all.len());
            }
            if doomed.is_empty() {
                return finish(true);
            }
            let refs: Vec<&WebsiteData> = doomed.iter().collect();
            // WebKit wants a Send callback; it runs on this (main) thread anyway.
            let finish = glib::thread_guard::ThreadGuard::new(finish);
            m.remove(
                WebsiteDataTypes::ALL,
                &refs,
                gio::Cancellable::NONE,
                move |r| {
                    if let Err(e) = &r {
                        eprintln!("safnet: forgetting website data: {e}");
                    }
                    (finish.into_inner())(r.is_ok());
                },
            );
        });
    }

    /// Sets both sessions' third-party cookie policy from the active window's current tab.
    pub fn update_cookie_policy(&self, active: &BrowserWindow) {
        let site = active.current_site();
        let policies = session_policies(active.private, &site, &active.allowed_sites());
        web::set_third_party(&self.sessions.normal, policies[0]);
        web::set_third_party(&self.sessions.private, policies[1]);
    }

    /// Clears history, kept and allowed sites, the downloads list and all website
    /// data, kept sites' included.
    pub fn forget_everything(&self) {
        let private = self
            .windows
            .borrow()
            .iter()
            .filter(|w| w.private)
            .map(|w| w.store.clone())
            .collect::<Vec<_>>();
        for store in std::iter::once(&self.store).chain(&private) {
            if let Err(e) = store.forget_everything() {
                eprintln!("safnet: forgetting history and sites: {e}");
            }
        }
        self.downloads.forget(|d| !d.running());
        for session in [&self.sessions.normal, &self.sessions.private] {
            if let Some(manager) = session.website_data_manager() {
                if let Some(icons) = manager.favicon_database() {
                    icons.clear();
                }
                manager.clear(
                    WebsiteDataTypes::ALL,
                    glib::TimeSpan::from_seconds(0),
                    gio::Cancellable::NONE,
                    |r| {
                        if let Err(e) = r {
                            eprintln!("safnet: forgetting everything: {e}");
                        }
                    },
                );
            }
        }
    }

    /// After the main loop: finish (or run) the cleanup, waiting at most CLEANUP_TIMEOUT.
    fn shutdown(self: &Rc<Self>) {
        let pending = self.on_disk && self.store.pref("cleanup_pending").as_deref() == Some("1");
        if !self.cleaning.get() && pending {
            self.windows.borrow_mut().clear();
            self.cleanup(|| {});
        }
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        let context = glib::MainContext::default();
        // Wakes the loop below so it notices the deadline.
        glib::timeout_add_local_once(CLEANUP_TIMEOUT, || {});
        while self.cleaning.get() && Instant::now() < deadline {
            context.iteration(true);
        }
    }
}

/// A Maps tab searching `name`, looking at it close up.
fn show_uri(name: &str, lon: f64, lat: f64) -> String {
    crate::search_page::uri_at(
        name,
        MapView {
            lon,
            lat,
            zoom: 16.0,
        },
    )
}

/// The website data entries whose site isn't kept.
fn forgettable(all: &[WebsiteData], kept: &HashSet<String>) -> Vec<WebsiteData> {
    let names: Vec<String> = all
        .iter()
        .filter_map(|d| d.name().map(|n| n.to_string()))
        .collect();
    let forget: HashSet<String> = to_forget(&names, kept).into_iter().collect();
    all.iter()
        .filter(|d| d.name().is_some_and(|n| forget.contains(n.as_str())))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn args_private_and_urls() {
        assert_eq!(
            parse_args(&s(&["--private", "a.org", "https://b.org"])),
            Launch {
                private: true,
                urls: s(&["a.org", "https://b.org"])
            }
        );
        assert_eq!(
            parse_args(&s(&["https://b.org"])),
            Launch {
                private: false,
                urls: s(&["https://b.org"])
            }
        );
        assert_eq!(
            parse_args(&[]),
            Launch {
                private: false,
                urls: vec![]
            }
        );
        // after "--" everything is a URL or path
        assert_eq!(
            parse_args(&s(&["--", "--private"])),
            Launch {
                private: false,
                urls: s(&["--private"])
            }
        );
    }

    #[test]
    fn only_the_active_windows_session_follows_its_site() {
        let allowed: HashSet<String> = ["bank.co.uk".to_string()].into();
        use ThirdParty::*;
        assert_eq!(
            session_policies(false, "bank.co.uk", &allowed),
            [Allow, Refuse]
        );
        assert_eq!(
            session_policies(false, "news.com", &allowed),
            [Refuse, Refuse]
        );
        assert_eq!(
            session_policies(true, "bank.co.uk", &allowed),
            [Refuse, Allow]
        );
        assert_eq!(session_policies(true, "", &allowed), [Refuse, Refuse]);
    }

    #[test]
    fn yes_sets_the_default_browser_for_our_desktop_file() {
        assert_eq!(
            MAKE_DEFAULT.join(" "),
            "xdg-settings set default-web-browser safnet.desktop"
        );
    }

    #[test]
    fn filter_hash_covers_the_block_list() {
        let lists = ["one", "two"];
        let none = filter_hash(&lists, &[]);
        assert_eq!(none, filter_hash(&lists, &[]));
        let a = filter_hash(&lists, &s(&["a.com"]));
        assert_ne!(none, a);
        assert_ne!(a, filter_hash(&lists, &s(&["a.com", "b.com"])));
        assert_ne!(a, filter_hash(&["one", "twO"], &s(&["a.com"])));
        // the same sites in another order make the same filter
        assert_eq!(
            filter_hash(&lists, &s(&["b.com", "a.com"])),
            filter_hash(&lists, &s(&["a.com", "b.com"]))
        );
    }

    #[test]
    fn list_hash_changes_with_text() {
        let a = list_hash(&["one", "two"]);
        assert_eq!(a, list_hash(&["one", "two"]));
        assert_ne!(a, list_hash(&["one", "twO"]));
        // list boundaries count
        assert_ne!(a, list_hash(&["onet", "wo"]));
        assert_eq!(list_hash(&[]), "cbf29ce484222325");
    }
}
