//! A browser window: tabs as WebViews in a Stack, keys, per-tab state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit6::prelude::*;
use webkit6::{BackForwardListItem, LoadEvent, UserMediaPermissionRequest, WebView};

use crate::address::{Search, resolve};
use crate::app::App;
use crate::blocked_page;
use crate::blocking::{Matcher, blocked_hosts};
use crate::chrome::{Chrome, cover_colour};
use crate::downloads::Downloads;
use crate::keys::{self, Action};
use crate::privacy;
use crate::site::{host_of, site_of};
use crate::store::Store;
use crate::tabs::{Closed, TabId, Tabs, main_colour};
use crate::web;

const NEW_TAB: &str = "safnet://newtab";
/// The stand-in page over a new tab: frames the tab draws after loading before
/// it fades, how long the fade takes, and the most it stays.
const COVER_FRAMES: u32 = 6;
const COVER_FADE_MS: f64 = 120.0;
const COVER_MAX_MS: u64 = 1000;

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

/// Whether a finished load goes into history: web pages and SafNet searches.
pub fn records_visit(private: bool, url: &str) -> bool {
    history_url(private, url).is_some()
}

/// The address a load goes into history under, if it does: a web page as it
/// is; a search's first Pages page (typed, or sent from the results page's
/// own form as `?q=a+b&tab=pages`) under its one canonical address, so each
/// search is one entry.
pub fn history_url(private: bool, url: &str) -> Option<String> {
    if private {
        return None;
    }
    if is_web(url) {
        return Some(url.to_string());
    }
    plain_search(url)
}

/// An http(s) page.
fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The canonical address of the first page of a search's Pages tab.
fn plain_search(url: &str) -> Option<String> {
    use crate::search::Tab;
    let r = crate::search_page::parse_uri(url)?;
    (r.tab == Tab::Pages && r.page == 1 && !r.q.trim().is_empty())
        .then(|| crate::search_page::uri(&r.q, Tab::Pages, 1))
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

/// Where a tab goes once the site its blocked page is about was unblocked.
#[derive(Debug, PartialEq, Eq)]
pub enum Resume {
    Back,
    Load(String),
}

/// Back where the person came from if they can go back, else on to the page they
/// were stopped at (if known), else the new tab page.
pub fn resume(can_go_back: bool, attempted: Option<&str>) -> Resume {
    if can_go_back {
        Resume::Back
    } else {
        Resume::Load(attempted.unwrap_or(NEW_TAB).to_string())
    }
}

/// The site of a URL, or "" when it has no host.
fn site_of_url(url: &str) -> String {
    host_of(url).map(|h| site_of(&h)).unwrap_or_default()
}

/// A tab's "asked for the microphone" mark stays while it stays on that site.
fn asked_mark_kept(asked_site: &str, new_url: &str) -> bool {
    site_of_url(new_url) == asked_site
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
    /// The last address on a blocked site this view was stopped at.
    attempted: RefCell<Option<String>>,
    /// Where to go once the filters no longer block the site just unblocked.
    resume: RefCell<Option<Resume>>,
    /// The blocked page is about to load (a stop can be reported twice).
    showing: Cell<bool>,
    /// The site that was refused the microphone on this tab, while it stays there.
    mic_asked: RefCell<Option<String>>,
    /// The address of the page last committed: what the view shows.
    committed: RefCell<String>,
}

/// Answers a view's `decide-policy` about blocked sites for its window.
struct WindowGuard(Weak<BrowserWindow>);

impl web::Guard for WindowGuard {
    fn check(&self, web: &WebView, uri: &str) -> Option<(String, bool)> {
        let w = self.0.upgrade()?;
        let site = w.app.blocked_site(uri)?;
        // The view has the lists' filter, or the blocked sites' own one.
        let filtered =
            w.view_of(web).is_some_and(|v| v.filtered.get()) || w.app.block_filter().is_some();
        let covered = filtered && w.app.covers(&site);
        Some((site, covered))
    }

    fn stopped(&self, web: &WebView, uri: &str, site: &str) {
        if let Some(w) = self.0.upgrade() {
            w.show_blocked(web, uri, site);
        }
    }

    fn unblock(&self, site: &str) {
        if let Some(w) = self.0.upgrade() {
            w.debug(&format!("unblock {site}"));
            w.app.set_blocked(site, false);
        }
    }

    fn shows(&self, web: &WebView) -> String {
        let view = self.0.upgrade().and_then(|w| w.view_of(web));
        view.map(|v| v.committed.borrow().clone())
            .unwrap_or_default()
    }

    fn skip(&self, web: &WebView, item: Option<BackForwardListItem>) {
        let Some(w) = self.0.upgrade() else { return };
        let Some(v) = w.view_of(web) else { return };
        // A blocked page about to load for the skipped address isn't needed.
        v.showing.set(false);
        let (me, view) = (self.0.clone(), Rc::downgrade(&v));
        glib::idle_add_local_once(move || {
            let (Some(w), Some(v)) = (me.upgrade(), view.upgrade()) else {
                return;
            };
            match item {
                Some(item) => v.web.go_to_back_forward_list_item(&item),
                None => w.load_in(&v, NEW_TAB),
            }
        });
    }
}

pub struct BrowserWindow {
    app: Rc<App>,
    me: Weak<BrowserWindow>,
    pub window: gtk::ApplicationWindow,
    pub overlay: gtk::Overlay,
    pub stack: gtk::Stack,
    pub chrome: Chrome,
    /// The stand-in page over a new tab until it has drawn (`cover_until_drawn`).
    cover: RefCell<Option<(TabId, gtk::DrawingArea)>>,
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
            cover: RefCell::new(None),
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
                w.app.window_activated(w.number);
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
    /// Lets `site` use the microphone (or no longer); not saved from private
    /// windows. Tabs it asked on reload so they can ask again.
    pub fn set_mic(&self, site: &str, on: bool) {
        if self.private {
            return;
        }
        if let Err(e) = self.app.store.allow_mic(site, on) {
            eprintln!("safnet: microphone for {site}: {e}");
            return;
        }
        self.app.mic_changed(site, on);
    }

    /// `site` may (or may no longer) use the microphone: tabs that asked reload
    /// to ask again; on a stop, every tab on it reloads, which ends any capture
    /// (WebKit would otherwise keep the stream, and its grant, until then).
    pub fn mic_changed(&self, site: &str, on: bool) {
        for view in self.views.borrow().values() {
            let asked = view.mic_asked.borrow().as_deref() == Some(site);
            let here = site_of_url(&view.committed.borrow()) == site;
            if asked {
                view.mic_asked.borrow_mut().take();
            }
            if (on && asked) || (!on && here) {
                view.web.reload();
            }
        }
        self.chrome.refresh();
    }

    /// Whether the current tab was refused the microphone.
    pub fn mic_asked(&self) -> bool {
        self.current_view()
            .is_some_and(|v| v.mic_asked.borrow().is_some())
    }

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

    /// Whether `web` is one of this window's tabs.
    pub fn holds_view(&self, web: &WebView) -> bool {
        self.view_of(web).is_some()
    }

    /// A tab showing a Maps page (the current one first) and its view.
    pub fn maps_tab(&self) -> Option<(TabId, WebView)> {
        let tabs = self.tabs.borrow();
        let is_maps = |t: &&crate::tabs::Tab| {
            crate::search_page::parse_uri(&t.url).is_some_and(|r| r.tab == crate::search::Tab::Maps)
        };
        let id = tabs
            .current()
            .filter(is_maps)
            .or_else(|| tabs.list().iter().find(is_maps))?
            .id;
        let web = self.views.borrow().get(&id)?.web.clone();
        Some((id, web))
    }

    /// Opens a tab; `related` is the opener when a page asked for it (WebKit then loads it).
    pub fn open_tab(&self, url: &str, after_current: bool, related: Option<&WebView>) -> WebView {
        let id = self.tabs.borrow_mut().open(url, after_current);
        self.cover_until_drawn(id);
        let web = self.add_view(id, related);
        self.show_current();
        web
    }

    fn add_view(&self, id: TabId, related: Option<&WebView>) -> WebView {
        let filter = self.app.filter();
        let web = web::new_view(
            &self.app.sessions,
            self.private,
            filter.as_ref(),
            related,
            self.guard(),
        );
        let view = Rc::new(View {
            web: web.clone(),
            filtered: Cell::new(filter.is_some()),
            resources: RefCell::new(Vec::new()),
            blocked: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
            attempted: RefCell::new(None),
            resume: RefCell::new(None),
            showing: Cell::new(false),
            mic_asked: RefCell::new(None),
            committed: RefCell::new(String::new()),
        });
        self.connect_view(id, &view);
        self.stack.add_child(&web);
        self.views.borrow_mut().insert(id, view.clone());
        if related.is_none() {
            self.load_in(&view, &self.tab_url(id));
        }
        web
    }

    /// What a view's `decide-policy` asks about blocked sites.
    fn guard(&self) -> Box<dyn web::Guard> {
        Box::new(WindowGuard(self.me.clone()))
    }

    fn view_of(&self, web: &WebView) -> Option<Rc<View>> {
        self.views
            .borrow()
            .values()
            .find(|v| &v.web == web)
            .cloned()
    }

    /// Shows the blocked page for `site` in `web` in place of `uri` (WebKit is
    /// left to finish the navigation it was deciding on first).
    fn show_blocked(&self, web: &WebView, uri: &str, site: &str) {
        let Some(v) = self.view_of(web) else { return };
        *v.attempted.borrow_mut() = Some(uri.to_string());
        self.debug(&format!("stopped {uri}"));
        let page = blocked_page::url(site);
        if web.uri().is_some_and(|u| u == page) || v.showing.replace(true) {
            return;
        }
        let view = Rc::downgrade(&v);
        glib::idle_add_local_once(move || {
            // Not if a skip past the blocked address took its place.
            if let Some(v) = view.upgrade()
                && v.showing.replace(false)
            {
                v.web.load_uri(&page);
            }
        });
    }

    /// The person blocked or unblocked `site`: tabs on it show the blocked page;
    /// tabs showing its blocked page go on once the filters are rebuilt.
    pub fn blocks_changed(&self, site: &str, blocked: bool) {
        for view in self.views.borrow().values() {
            let uri = view.web.uri().map(|u| u.to_string()).unwrap_or_default();
            if blocked {
                if self.app.blocked_site(&uri).as_deref() == Some(site) {
                    self.show_blocked(&view.web, &uri, site);
                }
            } else if blocked_page::page_site(&uri).as_deref() == Some(site) {
                let next = resume(view.web.can_go_back(), view.attempted.borrow().as_deref());
                *view.resume.borrow_mut() = Some(next);
                view.web.evaluate_javascript(
                    blocked_page::UNBLOCKING_JS,
                    None,
                    None,
                    None::<&gio::Cancellable>,
                    |_| {},
                );
            }
        }
    }

    /// The filters were rebuilt: tabs whose site was unblocked go on.
    pub fn resume_unblocked(&self) {
        for view in self.views.borrow().values() {
            let next = view.resume.borrow_mut().take();
            match next {
                Some(Resume::Back) => view.web.go_back(),
                Some(Resume::Load(url)) => self.load_in(view, &url),
                None => {}
            }
        }
    }

    /// The site the blocked panel is about: the current tab's, or the one its
    /// blocked page stopped (none for SafNet's other pages).
    pub fn panel_site(&self) -> String {
        let url = self.tabs.borrow().current().map(|t| t.url.clone());
        let url = url.unwrap_or_default();
        match blocked_page::page_site(&url) {
            Some(site) => site,
            None if url.starts_with("safnet:") => String::new(),
            None => site_of_url(&url),
        }
    }

    /// Whether the person blocked `site`.
    pub fn is_blocked(&self, site: &str) -> bool {
        self.app.is_blocked(site)
    }

    /// The blocked sites, sorted.
    pub fn blocked_sites(&self) -> Vec<String> {
        self.app.blocked_sites()
    }

    /// Blocks or unblocks `site` (in the app's list, for every window).
    pub fn set_blocked(&self, site: &str, blocked: bool) {
        self.app.set_blocked(site, blocked);
    }

    /// Loads `url` in `view`, or keeps it for when the content filter is ready.
    fn load_in(&self, view: &View, url: &str) {
        if let Some(site) = self.app.blocked_site(url) {
            view.pending.borrow_mut().take();
            *view.attempted.borrow_mut() = Some(url.to_string());
            view.web.load_uri(&blocked_page::url(&site));
            return;
        }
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
                    && let Some(url) = history_url(w.private, &uri)
                    && let Err(e) = w.store.retitle(&url, &title)
                {
                    eprintln!("safnet: history: {e}");
                }
                w.chrome.refresh();
                w.debug(&format!("title {title:?}"));
            }
        });
        let me = self.me.clone();
        let v = Rc::downgrade(view);
        web.connect_permission_request(move |_, request| {
            let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                // Other kinds keep WebKit's own answer (pointer lock yes, the
                // rest no).
                return false;
            };
            let Some(v) = v.upgrade() else {
                request.deny();
                return true;
            };
            // The page that is showing: the view's address already moves to a
            // navigation's target before it commits (or never does).
            let site = site_of_url(&v.committed.borrow());
            // Private windows go by the main store's choices too.
            let allowed = me
                .upgrade()
                .is_some_and(|w| !site.is_empty() && w.app.store.mic_allowed().contains(&site));
            let audio = media.is_for_audio_device();
            let display = webkit6::functions::user_media_permission_is_for_display_device(media);
            if web::user_media_decision(audio, media.is_for_video_device(), display, allowed) {
                request.allow();
            } else {
                request.deny();
                // Private windows can't allow it, so they don't hint either.
                if web::mic_hint(audio, display, allowed)
                    && !site.is_empty()
                    && let Some(w) = me.upgrade()
                    && !w.private
                {
                    *v.mic_asked.borrow_mut() = Some(site);
                    w.chrome.refresh();
                }
            }
            true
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
            if event == LoadEvent::Committed
                && let Some(v) = w.views.borrow().get(&id)
            {
                let uri = web.uri().map(|u| u.to_string()).unwrap_or_default();
                let left = v
                    .mic_asked
                    .borrow()
                    .as_deref()
                    .is_some_and(|site| !asked_mark_kept(site, &uri));
                if left {
                    v.mic_asked.borrow_mut().take();
                }
                *v.committed.borrow_mut() = uri;
            }
            if event == LoadEvent::Finished {
                let uri = web.uri().map(|u| u.to_string()).unwrap_or_default();
                if let Some(url) = history_url(w.private, &uri) {
                    let title = web.title().map(|t| t.to_string()).unwrap_or_default();
                    if let Err(e) = w.store.visit(&url, &title) {
                        eprintln!("safnet: history: {e}");
                    }
                }
                w.debug(&format!("loaded {uri}"));
                w.uncover_when_drawn(id, web);
            }
        });
        let me = self.me.clone();
        web.connect_load_failed(move |web, _, failing, error| {
            // The content filter stopped the page's own load (a redirect, a script
            // sending it on): the blocked page instead of WebKit's error page.
            let Some(w) = me.upgrade() else { return false };
            let Some(site) = w.app.blocked_site(failing) else {
                return false;
            };
            w.debug(&format!("load of {failing} failed: {error}"));
            w.show_blocked(web, failing, &site);
            true
        });
        let me = self.me.clone();
        web.connect_create(move |web, action| {
            let w = me.upgrade()?;
            let uri = action
                .request()
                .and_then(|r| r.uri())
                .map(|u| u.to_string())
                .unwrap_or_default();
            // A new window to a blocked site: nothing opens.
            if w.app.blocked_site(&uri).is_some() {
                w.debug(&format!("no window for {uri}"));
                return None;
            }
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
        // The page itself is heading to a blocked site (only the page's own
        // address shows here, never a frame's).
        if let Some(site) = self.app.blocked_site(uri) {
            self.show_blocked(&view.web, uri, &site);
        }
    }

    /// The lists' filter on unless the view shows an allowed site, which gets the
    /// blocked sites' filter alone; `replace` swaps in new filters.
    fn refilter(&self, view: &View, replace: bool) {
        let Some(filter) = self.app.filter() else {
            return;
        };
        let url = view.web.uri().map(|u| u.to_string()).unwrap_or_default();
        let want = !self.allowed_sites().contains(&site_of_url(&url));
        if want != view.filtered.get() || replace {
            let blocks = self.app.block_filter();
            web::set_filter(
                &view.web,
                if want { Some(&filter) } else { blocks.as_ref() },
            );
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
            } else if !was && view.filtered.get() && is_web(&uri) {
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

    /// Covers the page area with a stand-in page in the new tab page's colour
    /// until tab `id` has drawn (`uncover_when_drawn`), a second at most. A new
    /// view shows blank white, or garbage on Apple GPUs, for its first frames,
    /// and the bar's glass would blur that too.
    fn cover_until_drawn(&self, id: TabId) {
        self.uncover(None);
        let colour = cover_colour(self.chrome.page_dark());
        let stand_in = gtk::DrawingArea::new();
        stand_in.set_can_target(false);
        stand_in.set_draw_func(move |_, cr, _, _| {
            cr.set_source_rgb(
                f64::from(colour[0]),
                f64::from(colour[1]),
                f64::from(colour[2]),
            );
            let _ = cr.paint();
        });
        // Over the pages, under the bar.
        stand_in.insert_before(&self.overlay, Some(&self.chrome));
        self.chrome.set_covered(true);
        *self.cover.borrow_mut() = Some((id, stand_in));
        let me = self.me.clone();
        glib::timeout_add_local_once(Duration::from_millis(COVER_MAX_MS), move || {
            if let Some(w) = me.upgrade() {
                w.fade_cover(id);
            }
        });
    }

    /// Takes the stand-in away at once: for tab `only`, or whichever it is.
    fn uncover(&self, only: Option<TabId>) {
        let taken = {
            let mut cover = self.cover.borrow_mut();
            if cover
                .as_ref()
                .is_some_and(|(id, _)| only.is_none_or(|o| o == *id))
            {
                cover.take()
            } else {
                None
            }
        };
        if let Some((_, stand_in)) = taken {
            stand_in.unparent();
            self.chrome.set_covered(false);
        }
    }

    /// Tab `id` finished loading under the stand-in: let it draw a few frames,
    /// then fade the stand-in out.
    fn uncover_when_drawn(&self, id: TabId, web: &WebView) {
        if !self.cover.borrow().as_ref().is_some_and(|(c, _)| *c == id) {
            return;
        }
        let me = self.me.clone();
        let frames = Cell::new(0);
        web.add_tick_callback(move |_, _| {
            frames.set(frames.get() + 1);
            if frames.get() < COVER_FRAMES {
                return glib::ControlFlow::Continue;
            }
            if let Some(w) = me.upgrade() {
                w.fade_cover(id);
            }
            glib::ControlFlow::Break
        });
    }

    /// Fades tab `id`'s stand-in out, then takes it away.
    fn fade_cover(&self, id: TabId) {
        let stand_in = match self.cover.borrow().as_ref() {
            Some((c, w)) if *c == id => w.clone(),
            _ => return,
        };
        if stand_in.opacity() < 1.0 {
            return; // Already fading.
        }
        stand_in.set_opacity(0.999);
        // The page has drawn: the glass can blur it again.
        self.chrome.set_covered(false);
        let me = self.me.clone();
        let start = Cell::new(None);
        stand_in.add_tick_callback(move |w, clock| {
            let now = clock.frame_time();
            let t0 = start.get().unwrap_or(now);
            start.set(Some(t0));
            let ms = (now - t0) as f64 / 1000.0;
            let left = 1.0 - (ms / COVER_FADE_MS).min(1.0);
            w.set_opacity(left.max(0.001));
            if left > 0.0 {
                return glib::ControlFlow::Continue;
            }
            if let Some(me) = me.upgrade() {
                me.uncover(Some(id));
            }
            glib::ControlFlow::Break
        });
    }

    fn show_current(&self) {
        let current = self.tabs.borrow().current().map(|t| t.id);
        if self
            .cover
            .borrow()
            .as_ref()
            .is_some_and(|(c, _)| Some(*c) != current)
        {
            // Switched away from the covered tab.
            self.uncover(None);
        }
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
                if let Some(tab) = tab.filter(|t| is_web(&t.url))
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
    fn asked_mark_follows_site() {
        assert!(asked_mark_kept("a.org", "https://x.a.org/p"));
        assert!(!asked_mark_kept("a.org", "https://b.org/"));
    }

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
    fn unblocking_goes_back_or_on() {
        assert_eq!(resume(true, Some("https://x.com/a")), Resume::Back);
        assert_eq!(
            resume(false, Some("https://x.com/a")),
            Resume::Load("https://x.com/a".into())
        );
        assert_eq!(resume(false, None), Resume::Load(NEW_TAB.into()));
    }

    #[test]
    fn visits_recorded_for_web_pages_only() {
        assert!(records_visit(false, "https://a.org/x"));
        assert!(records_visit(false, "http://a.org"));
        assert!(!records_visit(true, "https://a.org/x"));
        assert!(!records_visit(false, "safnet://newtab"));
        assert!(records_visit(false, "safnet://search?q=x"));
        assert!(!records_visit(true, "safnet://search?q=x"));
        assert!(!records_visit(false, "safnet://search?q=x&tab=images"));
        assert!(!records_visit(false, "safnet://search?q=x&p=2"));
        assert!(!records_visit(false, "safnet://search"));
        assert!(is_web("http://a.org") && !is_web("safnet://search?q=x"));
        assert!(!records_visit(false, "about:blank"));
        assert!(!records_visit(false, "data:text/html,hi"));
        assert!(!records_visit(false, ""));
    }

    #[test]
    fn searches_from_the_results_form_are_recorded_canonically() {
        let form = "safnet://search?q=a+b&tab=pages";
        assert!(records_visit(false, form));
        assert!(!records_visit(true, form));
        assert_eq!(
            history_url(false, form).as_deref(),
            Some("safnet://search?q=a%20b")
        );
        assert_eq!(
            history_url(false, "safnet://search?q=rust+gtk&tab=pages").as_deref(),
            Some(crate::search_page::uri("rust gtk", crate::search::Tab::Pages, 1).as_str())
        );
        assert_eq!(history_url(true, form), None);
        assert_eq!(
            history_url(false, "https://a.org/x").as_deref(),
            Some("https://a.org/x")
        );
        for no in [
            "safnet://search?q=a+b&tab=images",
            "safnet://search?q=a+b&tab=pages&p=2",
            "safnet://search?q=&tab=pages",
            "safnet://search?q=+&tab=pages",
            "safnet://newtab",
        ] {
            assert_eq!(history_url(false, no), None, "{no}");
            assert!(!records_visit(false, no), "{no}");
        }
    }
}
