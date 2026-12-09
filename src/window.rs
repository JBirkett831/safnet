//! A browser window: tabs as WebViews in a Stack, keys, per-tab state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit6::prelude::*;
use webkit6::{LoadEvent, WebView};

use crate::address::{Search, resolve};
use crate::app::App;
use crate::blocking::{Matcher, blocked_hosts};
use crate::chrome::Chrome;
use crate::downloads::Downloads;
use crate::keys::{self, Action};
use crate::privacy;
use crate::site::{host_of, site_of};
use crate::store::Store;
use crate::tabs::{Closed, TabId, Tabs, main_colour};
use crate::web;

const NEW_TAB: &str = "safnet://newtab";

const ZOOM_MIN: f64 = 0.3;
const ZOOM_MAX: f64 = 5.0;

/// The zoom level after a zoom action (±10 %), or None for other actions.
pub fn zoomed(level: f64, a: Action) -> Option<f64> {
    let next = match a {
        Action::ZoomIn => level + 0.1,
        Action::ZoomOut => level - 0.1,
        Action::ZoomReset => return Some(1.0),
        _ => return None,
    };
    // Round to tenths so repeated steps don't drift.
    Some(((next * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX))
}

/// Whether a finished load goes into history.
pub fn records_visit(private: bool, url: &str) -> bool {
    !private && (url.starts_with("https://") || url.starts_with("http://"))
}

/// Blocked hosts to show for a page: none when the filter wasn't on it.
pub fn page_blocked(
    filtered: bool,
    m: &Matcher,
    page: &str,
    resources: &[(String, String)],
) -> Vec<(String, usize)> {
    if filtered {
        blocked_hosts(m, page, resources)
    } else {
        Vec::new()
    }
}

/// Whether loading `url` waits for the content filter: web pages do, until it's
/// ready or the wait `gave_up`.
pub fn defers_load(have_filter: bool, gave_up: bool, url: &str) -> bool {
    !have_filter && !gave_up && (url.starts_with("https://") || url.starts_with("http://"))
}

/// The site of a URL, or "" when it has no host.
fn site_of_url(url: &str) -> String {
    host_of(url).map(|h| site_of(&h)).unwrap_or_default()
}

/// One tab's web view and what its page reported.
struct View {
    web: WebView,
    /// Whether the content filter is on this view (off while it shows an allowed site).
    filtered: Cell<bool>,
    /// Everything the resources script reported for the current page.
    resources: RefCell<Vec<(String, String)>>,
    /// Blocked hosts with counts for the current page (for the blocked panel).
    blocked: RefCell<Vec<(String, usize)>>,
    /// A web page to load once the content filter is ready.
    pending: RefCell<Option<String>>,
}

pub struct BrowserWindow {
    app: Rc<App>,
    me: Weak<BrowserWindow>,
    pub window: gtk::ApplicationWindow,
    pub overlay: gtk::Overlay,
    pub stack: gtk::Stack,
    pub chrome: Chrome,
    pub tabs: RefCell<Tabs>,
    views: RefCell<HashMap<TabId, Rc<View>>>,
    /// The window's own store: the app's, or an in-memory one for private windows
    /// (which read allowed sites and bookmarks from the app's, and write no history).
    pub store: Rc<Store>,
    pub private: bool,
    pub number: usize,
}

impl BrowserWindow {
    /// A window with `urls` (typed text or URLs) as tabs, or one new tab.
    pub fn new(app: &Rc<App>, private: bool, number: usize, urls: &[String]) -> Rc<Self> {
        let stack = gtk::Stack::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        let chrome = Chrome::new(&stack);
        overlay.add_overlay(&chrome);
        let window = gtk::ApplicationWindow::builder()
            .application(&app.gtk)
            .title(if private {
                "SafNet (private)"
            } else {
                "SafNet"
            })
            .default_width(1200)
            .default_height(800)
            // meniscus draws the drop: no title strip.
            .decorated(false)
            .child(&overlay)
            .build();
        let store = if private {
            Rc::new(Store::memory())
        } else {
            app.store.clone()
        };
        let w = Rc::new_cyclic(|me| BrowserWindow {
            app: app.clone(),
            me: me.clone(),
            window,
            overlay,
            stack,
            chrome,
            tabs: RefCell::new(Tabs::new()),
            views: RefCell::new(HashMap::new()),
            store,
            private,
            number,
        });
        w.connect_window();
        w.chrome.attach(&w);
        let first = w.tabs.borrow().current().map(|t| t.id);
        if let (Some(id), Some(url)) = (first, urls.first()) {
            let url = w.resolve(url);
            if let Some(tab) = w.tabs.borrow_mut().get_mut(id) {
                tab.url = url;
            }
        }
        if let Some(id) = first {
            w.add_view(id, None);
        }
        for url in urls.iter().skip(1) {
            w.open_tab(&w.resolve(url), false, None);
        }
        if let Some(id) = first {
            w.tabs.borrow_mut().switch(id);
        }
        w.show_current();
        if urls.is_empty() {
            // The new tab page, with the address field ready.
            w.chrome.edit();
        }
        w
    }

    fn connect_window(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.me.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let (Some(w), Some(name)) = (me.upgrade(), key.name()) else {
                return glib::Propagation::Proceed;
            };
            let action = keys::action(
                state.contains(gdk::ModifierType::CONTROL_MASK),
                state.contains(gdk::ModifierType::SHIFT_MASK),
                state.contains(gdk::ModifierType::ALT_MASK),
                &name.to_lowercase(),
            );
            match action {
                // Escape reaches the page unless it closed a panel or the field.
                Some(Action::Escape) if !w.chrome.escape() => glib::Propagation::Proceed,
                Some(Action::Escape) => glib::Propagation::Stop,
                Some(a) => {
                    w.act(a);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        self.window.add_controller(keys);

        let me = self.me.clone();
        self.window.connect_is_active_notify(move |win| {
            if let (true, Some(w)) = (win.is_active(), me.upgrade()) {
                w.app.update_cookie_policy(&w);
            }
        });
        let me = self.me.clone();
        self.window.connect_close_request(move |_| {
            if let Some(w) = me.upgrade() {
                w.app.window_closed(w.number);
            }
            glib::Propagation::Proceed
        });
    }

    fn resolve(&self, input: &str) -> String {
        let search = Search::from_pref(self.app.store.pref("search").as_deref());
        resolve(input, &search)
    }

    fn debug(&self, what: &str) {
        if crate::app::debugging() {
            let tabs = self.tabs.borrow();
            let urls: Vec<&str> = tabs.list().iter().map(|t| t.url.as_str()).collect();
            eprintln!(
                "safnet[w{}{}]: {what}; tabs={urls:?} current={:?}",
                self.number,
                if self.private { " private" } else { "" },
                tabs.current_index()
            );
        }
    }

    fn current_view(&self) -> Option<Rc<View>> {
        let id = self.tabs.borrow().current()?.id;
        self.views.borrow().get(&id).cloned()
    }

    pub fn current_web(&self) -> Option<WebView> {
        self.current_view().map(|v| v.web.clone())
    }

    /// The app's on-disk store (bookmarks, allowed and kept sites, prefs).
    pub fn main_store(&self) -> Rc<Store> {
        self.app.store.clone()
    }

    /// Allowed sites: the app's, plus a private window's own.
    pub fn allowed_sites(&self) -> std::collections::HashSet<String> {
        let mut all = self.app.store.allowed();
        if self.private {
            all.extend(self.store.allowed());
        }
        all
    }

    /// Allows (or blocks again) a site. A private window's allow stays in memory;
    /// blocking again there touches the app's store only if it allowed the site.
    pub fn set_allowed(&self, site: &str, allowed: bool) {
        let mut stores = vec![&self.store];
        if self.private && !allowed && self.app.store.allowed().contains(site) {
            stores.push(&self.app.store);
        }
        for store in stores {
            if let Err(e) = store.allow(site, allowed) {
                eprintln!("safnet: allowing {site}: {e}");
            }
        }
        for (id, view) in self.views.borrow().iter() {
            self.refilter(view, false);
            self.count_blocked(*id, view);
        }
        self.apply_cookie_policy();
        if let Some(v) = self.current_view() {
            v.web.reload();
        }
    }

    /// Keeps (or stops keeping) a site's sign-in; never from a private window.
    pub fn set_kept(&self, site: &str, kept: bool) {
        if !self.private
            && let Err(e) = self.app.store.keep(site, kept)
        {
            eprintln!("safnet: keeping {site}: {e}");
        }
    }

    /// The app's downloads (this session's list).
    pub fn downloads(&self) -> Rc<Downloads> {
        self.app.downloads.clone()
    }

    /// The first-run question's answer.
    pub fn answer_default(&self, yes: bool) {
        self.app.answer_default(yes, &self.chrome);
    }

    pub fn forget_everything(&self) {
        self.app.forget_everything();
    }

    pub fn focus_page(&self) {
        if let Some(v) = self.current_view() {
            v.web.grab_focus();
        }
    }

    pub fn switch_tab(&self, id: TabId) {
        self.tabs.borrow_mut().switch(id);
        self.show_current();
    }

    /// Blocked hosts with counts on the current tab's page.
    pub fn blocked(&self) -> Vec<(String, usize)> {
        self.current_view()
            .map(|v| v.blocked.borrow().clone())
            .unwrap_or_default()
    }

    /// Opens a tab; `related` is the opener when a page asked for it (WebKit then loads it).
    fn open_tab(&self, url: &str, after_current: bool, related: Option<&WebView>) -> WebView {
        let id = self.tabs.borrow_mut().open(url, after_current);
        let web = self.add_view(id, related);
        self.show_current();
        web
    }

    fn add_view(&self, id: TabId, related: Option<&WebView>) -> WebView {
        let filter = self.app.filter();
        let web = web::new_view(&self.app.sessions, self.private, filter.as_ref(), related);
        let view = Rc::new(View {
            web: web.clone(),
            filtered: Cell::new(filter.is_some()),
            resources: RefCell::new(Vec::new()),
            blocked: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
        });
        self.connect_view(id, &view);
        self.stack.add_child(&web);
        self.views.borrow_mut().insert(id, view.clone());
        if related.is_none() {
            self.load_in(&view, &self.tab_url(id));
        }
        web
    }

    /// Loads `url` in `view`, or keeps it for when the content filter is ready.
    fn load_in(&self, view: &View, url: &str) {
        if defers_load(
            self.app.filter().is_some(),
            self.app.gave_up_on_filter(),
            url,
        ) {
            *view.pending.borrow_mut() = Some(url.to_string());
            self.app.wait_for_filter();
            self.debug(&format!("waiting for the filter to load {url}"));
        } else {
            view.pending.borrow_mut().take();
            view.web.load_uri(url);
        }
    }

    /// The filter isn't coming (soon): load the pages that waited for it.
    pub fn load_waiting(&self) {
        for view in self.views.borrow().values() {
            let url = view.pending.borrow_mut().take();
            if let Some(url) = url {
                view.web.load_uri(&url);
            }
        }
    }

    fn tab_url(&self, id: TabId) -> String {
        let tabs = self.tabs.borrow();
        let tab = tabs.list().iter().find(|t| t.id == id);
        tab.map(|t| t.url.clone()).unwrap_or_default()
    }

    fn connect_view(&self, id: TabId, view: &Rc<View>) {
        let web = &view.web;
        let me = self.me.clone();
        let v = Rc::downgrade(view);
        web.connect_uri_notify(move |web| {
            if let (Some(w), Some(v), Some(uri)) = (me.upgrade(), v.upgrade(), web.uri()) {
                w.page_changed(id, &v, &uri);
            }
        });
        let me = self.me.clone();
        web.connect_title_notify(move |web| {
            if let Some(w) = me.upgrade() {
                let title = web.title().map(|t| t.to_string()).unwrap_or_default();
                if let Some(tab) = w.tabs.borrow_mut().get_mut(id) {
                    tab.title = title.clone();
                }
                let uri = web.uri().map(|u| u.to_string()).unwrap_or_default();
                if !title.is_empty()
                    && records_visit(w.private, &uri)
                    && let Err(e) = w.store.retitle(&uri, &title)
                {
                    eprintln!("safnet: history: {e}");
                }
                w.chrome.refresh();
                w.debug(&format!("title {title:?}"));
            }
        });
        let me = self.me.clone();
        web.connect_estimated_load_progress_notify(move |web| {
            if let Some(w) = me.upgrade() {
                let loading = web.is_loading();
                let changed = w
                    .tabs
                    .borrow_mut()
                    .get_mut(id)
                    .map(|tab| std::mem::replace(&mut tab.loading, loading) != loading);
                if changed == Some(true) {
                    w.chrome.refresh();
                }
            }
        });
        let me = self.me.clone();
        web.connect_favicon_notify(move |web| {
            let colour = web.favicon().and_then(|tex| {
                let mut down = gdk::TextureDownloader::new(&tex);
                down.set_format(gdk::MemoryFormat::R8g8b8a8);
                main_colour(&down.download_bytes().0)
            });
            if let Some(w) = me.upgrade() {
                if let Some(tab) = w.tabs.borrow_mut().get_mut(id) {
                    tab.colour = colour;
                }
                w.chrome.refresh();
            }
        });
        let me = self.me.clone();
        web.connect_load_changed(move |web, event| {
            let Some(w) = me.upgrade() else { return };
            if let Some(tab) = w.tabs.borrow_mut().get_mut(id) {
                tab.loading = event != LoadEvent::Finished;
            }
            let current = w.tabs.borrow().current().is_some_and(|t| t.id == id);
            if event == LoadEvent::Started && current {
                w.chrome.untuck();
            }
            w.chrome.refresh();
            if event == LoadEvent::Finished {
                let uri = web.uri().map(|u| u.to_string()).unwrap_or_default();
                if records_visit(w.private, &uri) {
                    let title = web.title().map(|t| t.to_string()).unwrap_or_default();
                    if let Err(e) = w.store.visit(&uri, &title) {
                        eprintln!("safnet: history: {e}");
                    }
                }
                w.debug(&format!("loaded {uri}"));
            }
        });
        let me = self.me.clone();
        web.connect_create(move |web, action| {
            let w = me.upgrade()?;
            let uri = action
                .request()
                .and_then(|r| r.uri())
                .map(|u| u.to_string())
                .unwrap_or_default();
            Some(w.open_tab(&uri, true, Some(web)).upcast())
        });
        let me = self.me.clone();
        web.connect_close(move |_| {
            if let Some(w) = me.upgrade() {
                w.close_tab(id);
            }
        });
        let me = self.me.clone();
        let v = Rc::downgrade(view);
        web::on_message(web, "safnetSignin", move |msg| {
            // Private windows keep no sign-ins; only the tab's own site can be kept.
            let (Some(w), Some(v)) = (me.upgrade().filter(|w| !w.private), v.upgrade()) else {
                return;
            };
            let top = v.web.uri().map(|u| u.to_string()).unwrap_or_default();
            if let Some(site) = privacy::top_signin_site(msg, &top) {
                w.set_kept(&site, true);
            }
        });
        let me = self.me.clone();
        let v = Rc::downgrade(view);
        web::on_message(web, "safnetResources", move |msg| {
            let (Some(w), Some(v)) = (me.upgrade(), v.upgrade()) else {
                return;
            };
            v.resources.borrow_mut().extend(privacy::resources(msg));
            w.count_blocked(id, &v);
        });
        let me = self.me.clone();
        web::on_message(web, "safnetScroll", move |msg| {
            if let Some(w) = me.upgrade()
                && w.tabs.borrow().current().is_some_and(|t| t.id == id)
            {
                w.chrome.scrolled(msg == "down");
            }
        });
    }

    /// Recounts what the filter blocked on the tab's page (once the matcher exists).
    fn count_blocked(&self, id: TabId, view: &View) {
        if let Some(m) = self.app.matcher() {
            let page = self.tab_url(id);
            *view.blocked.borrow_mut() =
                page_blocked(view.filtered.get(), &m, &page, &view.resources.borrow());
            self.chrome.refresh();
            self.debug(&format!("blocked {:?}", view.blocked.borrow()));
        }
    }

    /// Called when the app's matcher is ready: count pages that reported before it was.
    pub fn recount(&self) {
        for (id, view) in self.views.borrow().iter() {
            if !view.resources.borrow().is_empty() {
                self.count_blocked(*id, view);
            }
        }
    }

    /// The tab navigated: new URL, fresh blocked list, filter and cookie policy for its site.
    fn page_changed(&self, id: TabId, view: &View, uri: &str) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(id) {
            tab.url = uri.to_string();
        }
        view.resources.borrow_mut().clear();
        view.blocked.borrow_mut().clear();
        self.refilter(view, false);
        if self.tabs.borrow().current().is_some_and(|t| t.id == id) {
            self.apply_cookie_policy();
        }
        self.chrome.refresh();
        self.debug(&format!("uri {uri}"));
    }

    /// Filter on unless the view shows an allowed site; `replace` swaps in a new filter.
    fn refilter(&self, view: &View, replace: bool) {
        let Some(filter) = self.app.filter() else {
            return;
        };
        let url = view.web.uri().map(|u| u.to_string()).unwrap_or_default();
        let want = !self.allowed_sites().contains(&site_of_url(&url));
        if want != view.filtered.get() || (want && replace) {
            web::set_filter(&view.web, want.then_some(&filter));
            view.filtered.set(want);
        }
    }

    /// Called when the app compiled a (new) filter: pages waiting for it load,
    /// pages loaded without it load again.
    pub fn filter_changed(&self) {
        for (id, view) in self.views.borrow().iter() {
            let was = view.filtered.get();
            self.refilter(view, true);
            let pending = view.pending.borrow_mut().take();
            let uri = view.web.uri().map(|u| u.to_string()).unwrap_or_default();
            if let Some(url) = pending {
                self.debug(&format!("filter ready: loading {url}"));
                view.web.load_uri(&url);
            } else if !was && view.filtered.get() && records_visit(false, &uri) {
                self.debug(&format!("filter ready: reloading {uri}"));
                view.web.reload();
            }
            self.count_blocked(*id, view);
        }
    }

    /// The site of the current tab, or "".
    pub fn current_site(&self) -> String {
        let url = self.tabs.borrow().current().map(|t| t.url.clone());
        site_of_url(&url.unwrap_or_default())
    }

    /// The cookie policy is session-wide: only the app's active window sets it.
    fn apply_cookie_policy(&self) {
        let active = self.app.gtk.active_window();
        if active.is_some_and(|a| &a == self.window.upcast_ref::<gtk::Window>()) {
            self.app.update_cookie_policy(self);
        }
    }

    fn show_current(&self) {
        if let Some(view) = self.current_view() {
            self.stack.set_visible_child(&view.web);
            view.web.grab_focus();
        }
        self.apply_cookie_policy();
        self.chrome.refresh();
        self.debug("show");
    }

    pub fn close_tab(&self, id: TabId) {
        let closed = self.tabs.borrow_mut().close(id);
        // Out of `views` before the stack lets go of it (that can call back in).
        let view = self.views.borrow_mut().remove(&id);
        if let Some(view) = view {
            self.stack.remove(&view.web);
        }
        self.debug("close");
        match closed {
            Closed::LastTab => self.window.close(),
            Closed::Tab => self.show_current(),
        }
    }

    /// Opens typed text (URL or search) in a new tab at the end.
    pub fn open(&self, input: &str) {
        self.open_tab(&self.resolve(input), false, None);
    }

    /// Loads typed text (URL or search) in the current tab.
    pub fn load(&self, input: &str) {
        let url = self.resolve(input);
        if let Some(view) = self.current_view() {
            self.load_in(&view, &url);
        }
    }

    pub fn act(&self, a: Action) {
        let current = self.tabs.borrow().current().map(|t| t.id);
        let view = self.current_view();
        match a {
            Action::NewTab => {
                self.open_tab(NEW_TAB, false, None);
                self.chrome.edit();
            }
            Action::CloseTab => {
                if let Some(id) = current {
                    self.close_tab(id);
                }
            }
            Action::ReopenTab => {
                let reopened = self.tabs.borrow_mut().reopen();
                if let Some(id) = reopened {
                    self.add_view(id, None);
                    self.show_current();
                }
            }
            Action::FocusAddress => self.chrome.edit(),
            Action::NextTab | Action::PrevTab => {
                self.tabs
                    .borrow_mut()
                    .next(if a == Action::NextTab { 1 } else { -1 });
                self.show_current();
            }
            Action::Tab(n) => {
                self.tabs.borrow_mut().nth(n);
                self.show_current();
            }
            Action::Reload => view.iter().for_each(|v| v.web.reload()),
            Action::Back => view.iter().for_each(|v| v.web.go_back()),
            Action::Forward => view.iter().for_each(|v| v.web.go_forward()),
            Action::Bookmark => {
                let tab = self.tabs.borrow().current().cloned();
                // Web pages only, as for history; private windows bookmark too.
                if let Some(tab) = tab.filter(|t| records_visit(false, &t.url))
                    && let Err(e) = self.app.store.toggle_bookmark(&tab.url, &tab.title)
                {
                    eprintln!("safnet: bookmark: {e}");
                }
                self.chrome.refresh();
            }
            Action::PrivateWindow => self.app.open_window(true, &[]),
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                if let Some(v) = view
                    && let Some(level) = zoomed(v.web.zoom_level(), a)
                {
                    v.web.set_zoom_level(level);
                }
            }
            Action::FullScreen => {
                if self.window.is_fullscreen() {
                    self.window.unfullscreen();
                } else {
                    self.window.fullscreen();
                }
            }
            Action::ForgetEverything => self.chrome.confirm_forget(),
            Action::Escape => {
                self.chrome.escape();
            }
            Action::Find => self.chrome.find(),
            Action::ToggleBeads => self.chrome.toggle_beads(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_by_ten_percent() {
        assert_eq!(zoomed(1.0, Action::ZoomIn), Some(1.1));
        assert_eq!(zoomed(1.1, Action::ZoomIn), Some(1.2));
        assert_eq!(zoomed(1.0, Action::ZoomOut), Some(0.9));
        assert_eq!(zoomed(0.7, Action::ZoomOut), Some(0.6));
        assert_eq!(zoomed(2.3, Action::ZoomReset), Some(1.0));
        assert_eq!(zoomed(0.3, Action::ZoomOut), Some(0.3));
        assert_eq!(zoomed(5.0, Action::ZoomIn), Some(5.0));
        assert_eq!(zoomed(1.0, Action::Reload), None);
    }

    #[test]
    fn unfiltered_pages_count_nothing_blocked() {
        let m = crate::blocking::Matcher::new(&["||tracker.example^"]);
        let res = [(
            "https://tracker.example/t.js".to_string(),
            "script".to_string(),
        )];
        let page = "https://news.org/";
        assert_eq!(
            page_blocked(true, &m, page, &res),
            [("tracker.example".to_string(), 1)]
        );
        // allowed site, or no filter yet: nothing was blocked
        assert!(page_blocked(false, &m, page, &res).is_empty());
    }

    #[test]
    fn web_loads_wait_for_the_filter() {
        assert!(defers_load(false, false, "https://a.org/"));
        assert!(defers_load(false, false, "http://a.org/"));
        assert!(!defers_load(false, false, "safnet://newtab"));
        assert!(!defers_load(false, false, "file:///home/me/a.html"));
        assert!(!defers_load(true, false, "https://a.org/"));
        // after the safety timeout everything loads
        assert!(!defers_load(false, true, "https://a.org/"));
    }

    #[test]
    fn visits_recorded_for_web_pages_only() {
        assert!(records_visit(false, "https://a.org/x"));
        assert!(records_visit(false, "http://a.org"));
        assert!(!records_visit(true, "https://a.org/x"));
        assert!(!records_visit(false, "safnet://newtab"));
        assert!(!records_visit(false, "about:blank"));
        assert!(!records_visit(false, "data:text/html,hi"));
        assert!(!records_visit(false, ""));
    }
}
